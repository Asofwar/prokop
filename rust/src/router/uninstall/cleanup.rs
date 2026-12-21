//! Remove owned files only. In particular, the backup directory, the
//! TorrServer data volume and unrelated DNS and cron settings may be shared.
use super::*;
use runtime::{DPI, FORMER, LOADER};
const SERVICES: &[&str] = &[
    "prokop",
    "prokop-killswitch",
    "prokop-torrserver-direct",
    "prokop-torrserver",
    "prokop-dns-failsafe",
    "prokop-fw-watch",
    "sing-box",
];
const PREVIOUS_TABLES: &[&str] = &[
    "ForkopTable",
    "ForkopTableDpiGuard",
    "ForkopConfigRestore",
    "ForkopConfigRestoreDpiGuard",
    "ForkopAutotuneProbe",
    "ForkopAutotuneVerify",
    "ForkopTorrServerDirect",
    "ForkopKillswitch",
    "ForkopVpnGuard",
];

fn owned_link(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(['S', 'K']) else {
        return false;
    };
    let service = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    rest != service && (SERVICES.contains(&service) || FORMER.contains(&service))
}
fn remove(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(path)?,
        Ok(_) => fs::remove_file(path)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    Ok(())
}
impl Removal<'_> {
    fn checked(&self, name: &str) -> Result<PathBuf> {
        let path = self.root.join(name);
        if let Some(p) = path.parent().filter(|p| p.is_dir()) {
            require(p.canonicalize()?.starts_with(&self.root))?;
        }
        Ok(path)
    }
    fn prune(&self, dir: &str, select: impl Fn(&str, &fs::FileType) -> bool) -> Result<()> {
        let path = self.root.join(dir);
        if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
            return Ok(());
        }
        require(path.canonicalize()?.starts_with(&self.root))?;
        for item in fs::read_dir(path)? {
            let file = item?;
            if select(&file.file_name().to_string_lossy(), &file.file_type()?) {
                remove(&file.path())?;
            }
        }
        Ok(())
    }
    fn filter(&self, path: &str, owned: impl Fn(&str) -> bool) -> Result<bool> {
        let file = self.checked(path)?;
        if !file.try_exists()? {
            return Ok(false);
        }
        require(file.canonicalize()?.starts_with(&self.root))?;
        let input = fs::read_to_string(&file)?;
        let lines: String = input.split_inclusive('\n').filter(|l| !owned(l)).collect();
        if input == lines {
            return Ok(false);
        }
        require(fs::read_to_string(&file)? == input)?;
        durable(file, lines, 0o644)?;
        Ok(true)
    }
    fn dns(&self) -> Result<()> {
        let file = self.checked("etc/config/dhcp")?;
        if !file.try_exists()? {
            return Ok(());
        }
        require(file.canonicalize()?.starts_with(&self.root))?;
        if self.router.cursor()?.remove_if(
            file.to_str().ok_or_else(failed)?,
            "dhcp.@dnsmasq[0].serversfile",
            &[
                "/etc/prokop/killswitch/dnsmasq.servers",
                "/etc/forkop/killswitch/dnsmasq.servers",
            ],
        )? {
            self.service("etc/init.d/dnsmasq", "restart");
        }
        Ok(())
    }
    fn optional(&self) -> Result<()> {
        for name in ["usr/bin/zms", "usr/bin/zmsA"] {
            let path = self.checked(name)?;
            if fs::symlink_metadata(&path).is_ok_and(|m| m.is_file())
                && read(&path).lines().any(|s| {
                    matches!(
                        s,
                        "# Prokop Zapret-Manager launcher" | "# Forkop X Zapret-Manager launcher"
                    ) || s.contains("/zapret-manager/proxy/")
                })
            {
                fs::remove_file(path)?;
            }
        }
        let exe = self.checked("opt/torrserver/torrserver")?;
        let marker = self.checked("opt/torrserver/prokop-managed.json")?;
        if [&exe, &marker]
            .iter()
            .all(|f| fs::symlink_metadata(f).is_ok_and(|m| m.is_file()))
        {
            let hash = sha256(&exe.to_string_lossy());
            if !hash.is_empty() && read(&marker).contains(&format!("\"{hash}\"")) {
                fs::remove_file(exe)?;
                fs::remove_file(marker)?;
            }
        }
        for name in [
            "torrserver.prokop-new",
            "torrserver.prokop-old",
            "prokop-managed.json.tmp",
            "prokop-managed.json.prokop-old",
        ] {
            remove_file(self.checked(&format!("opt/torrserver/{name}"))?);
        }
        self.prune("etc/prokop-backups", |name, kind| {
            kind.is_file()
                && (name == "configuration.tar.gz"
                    || name
                        .strip_prefix(".configuration.")
                        .is_some_and(|n| n.len() == 6))
        })?;
        let _ = fs::remove_dir(self.checked("etc/prokop-backups")?);
        Ok(())
    }
    fn tables(&self) {
        if self.live() {
            if self.tool("ubus") {
                for name in FORMER {
                    quiet(
                        "ubus",
                        &[
                            "call",
                            "service",
                            "delete",
                            &json!({"name":name}).to_string(),
                        ],
                    );
                }
            }
            if self.tool("nft") {
                for table in PREVIOUS_TABLES.iter().copied().chain(["ProkopKillswitch"]) {
                    quiet("nft", &["delete", "table", "inet", table]);
                }
            }
        }
        for table in DPI {
            if self.table(table) {
                quiet("nft", &["delete", "table", "inet", table]);
            }
        }
    }
    pub(super) fn cleanup(&self) -> Result<()> {
        self.tables();
        let detached = self.dns();
        for name in ["prokop", "forkop"] {
            let dir = format!("etc/{name}");
            if detached.is_ok() {
                remove(&self.checked(&dir)?)?
            } else {
                self.prune(&dir, |name, _| name != "killswitch")?;
                if self.root.join(&dir).join("killswitch").exists() {
                    eprintln!("dnsmasq still uses /{dir}/killswitch/dnsmasq.servers or DHCP configuration was not readable");
                }
            }
            for dir in ["usr/lib", "usr/share", "www/luci-static/resources/view"] {
                remove(&self.checked(&format!("{dir}/{name}"))?)?;
            }
            for file in [
                format!("usr/bin/{name}"),
                format!("usr/libexec/{name}-ro"),
                format!("etc/uci-defaults/50_luci-{name}"),
                format!("usr/share/luci/menu.d/luci-app-{name}.json"),
                format!("usr/share/rpcd/acl.d/luci-app-{name}.json"),
                format!("usr/share/nftables.d/ruleset-post/90-{name}-killswitch.nft"),
            ] {
                remove_file(self.checked(&file)?);
            }
        }
        for name in ["prokop", "forkop", "sing-box"] {
            for suffix in [
                "",
                ".apk-new",
                ".apk-old",
                "-opkg",
                ".opkg-new",
                ".opkg-old",
                ".opkg-dist",
            ] {
                remove_file(self.checked(&format!("etc/config/{name}{suffix}"))?);
            }
        }
        for name in SERVICES.iter().chain(FORMER.iter()) {
            remove_file(self.checked(&format!("etc/init.d/{name}"))?);
        }
        for file in [
            "usr/libexec/prokop-core",
            "usr/bin/sing-box",
            "usr/lib/libcronet.so",
            "etc/hotplug.d/ntp/60-prokop-time",
            LOADER,
            "etc/init.d/forkop-guard",
            "etc/hotplug.d/iface/95-forkop-guard",
            "lib/upgrade/keep.d/forkop-guard",
            "lib/upgrade/keep.d/forkop-killswitch",
        ] {
            remove_file(self.checked(file)?);
        }
        for dir in ["etc/sing-box", "tmp/sing-box", "etc/forkop-backups"] {
            remove(&self.checked(dir)?)?;
        }
        self.optional()?;
        self.prune("etc/rc.d", |name, kind| !kind.is_dir() && owned_link(name))?;
        self.prune("usr/lib/lua/luci/i18n", |n, kind| {
            !kind.is_dir() && (n.starts_with("prokop.") || n.starts_with("forkop."))
        })?;
        self.prune("tmp/luci-modulecache", |_, kind| kind.is_file())?;
        for dir in ["tmp", "var/run"] {
            self.prune(dir, |n, kind| {
                n == "forkop"
                    || n.starts_with("forkop-")
                    || n.starts_with("forkop.")
                    || (dir == "tmp" && n.starts_with("luci-indexcache") && kind.is_file())
            })?;
        }
        if self.filter("etc/crontabs/root", |l| l.contains("# forkop-"))? && self.live() {
            self.service("etc/init.d/cron", "reload");
        }
        self.filter("etc/iproute2/rt_tables", |l| {
            l.split_whitespace().take(2).eq(["105", "forkop"])
        })?;
        self.prune(RUN, |name, _| name != LOCK && name != ACTION)?;
        if detached.is_err()
            && ["etc/prokop/killswitch", "etc/forkop/killswitch"]
                .iter()
                .any(|dir| self.root.join(dir).exists())
        {
            return Err(invalid("could not safely detach the dnsmasq servers file"));
        }
        Ok(())
    }
}
