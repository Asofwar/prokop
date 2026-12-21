//! Wait for existing configuration writers and verify the data plane is
//! actually down before handing the package database to apk or opkg.
use super::*;
pub(super) const LOADER: &str = "usr/share/nftables.d/ruleset-post/90-prokop-killswitch-loader.nft";
pub(super) const BACKUP: &str = "etc/prokop-backups/configuration.tar.gz";
pub(super) const DPI: [&str; 3] = [
    "ProkopTableDpiGuard",
    "ProkopConfigRestoreDpiGuard",
    "ProkopTraffic",
];
pub(super) const FORMER: [&str; 3] = ["forkop", "forkop-killswitch", "forkop-torrserver-direct"];

fn own_rule(line: &str) -> bool {
    let mut parts = line.split_whitespace();
    if parts.next() != Some("105:") {
        return false;
    }
    let mut prev = "";
    for part in parts {
        if (prev == "lookup" && matches!(part, "prokop" | "105"))
            || (prev == "fwmark"
                && part.split_once('/').is_some_and(|(mark, mask)| {
                    num(mark) == Some(0x4000000) && num(mask) == Some(0x4000000)
                }))
        {
            return true;
        }
        prev = part;
    }
    false
}

impl Removal<'_> {
    fn writers(&self) -> Result<Vec<String>> {
        let mut jobs = Vec::new();
        let core = self.root.join("usr/libexec/prokop-core");
        let worker = env::current_exe()?;
        let lib = self.root.join("usr/lib/prokop");
        for entry in fs::read_dir("/proc")?.flatten() {
            let pid = entry.file_name().to_string_lossy().into_owned();
            if !process::valid_pid(&pid) {
                continue;
            }
            let exe = process::executable(&pid);
            let exe = Path::new(exe.trim_end_matches(" (deleted)"));
            if exe != core && exe != worker {
                continue;
            }
            let args = process::argv(&pid);
            let [_, protocol, name, root, action, ..] = args.as_slice() else {
                continue;
            };
            if protocol == "router-v1"
                && (Path::new(root) == lib
                    || (self.root == Path::new("/") && Path::new(root) == self.router.modules()))
                && writes_config(name, action)
            {
                jobs.push(format!("{name} {action} (pid {pid})"));
            }
        }
        Ok(jobs)
    }
    pub(super) fn transactions(&mut self) -> Result<()> {
        let mut jobs = self.writers()?;
        if jobs.is_empty() {
            return Ok(());
        }
        self.phase("transactions")?;
        for _ in 0..60 {
            if self.tool("sleep") {
                run("sleep", &["1"]);
            } else {
                std::thread::sleep(Duration::from_secs(1));
            }
            jobs = self.writers()?;
            if jobs.is_empty() {
                return Ok(());
            }
        }
        Err(invalid(format!(
            "Prokop is still changing its configuration: {}. Nothing was removed.",
            jobs.join(", ")
        )))
    }
    pub(super) fn service(&self, name: &str, op: &str) -> bool {
        let path = self.root.join(name);
        !executable(&path)
            || (path.canonicalize().is_ok_and(|p| p.starts_with(&self.root))
                && run(&path.to_string_lossy(), &[op]))
    }
    fn disable(&self, name: &str, required: bool) -> Result<()> {
        for op in ["stop", "disable"] {
            if !self.service(&format!("etc/init.d/{name}"), op) && required {
                return Err(invalid(format!("{name} {op} failed")));
            }
        }
        Ok(())
    }
    pub(super) fn stop(&mut self) -> Result<()> {
        self.disable(FORMER[0], false)?;
        self.service("usr/bin/forkop", "killswitch_disable");
        for name in &FORMER[1..] {
            self.disable(name, false)?;
        }
        self.service("usr/bin/forkop", "dnsmasq_restore");
        let stopped = self.service("etc/init.d/prokop", "stop");
        self.leftovers(false)?;
        if !stopped || !self.service("etc/init.d/prokop", "disable") {
            return Err(invalid("Prokop could not be stopped. Nothing was removed."));
        }
        for name in [
            "prokop-fw-watch",
            "prokop-torrserver",
            "prokop-dns-failsafe",
        ] {
            self.disable(name, false)?;
        }
        self.disable("prokop-torrserver-direct", true)?;
        self.service("usr/bin/prokop", "killswitch_disable");
        self.disable("prokop-killswitch", false)?;
        if !self.service("usr/bin/prokop", "dnsmasq_restore") {
            return Err(invalid("dnsmasq restore failed"));
        }
        self.disable("sing-box", true)
    }
    pub(super) fn table(&self, name: &str) -> bool {
        self.tool("nft") && quiet("nft", &["-t", "list", "table", "inet", name])
    }
    pub(super) fn leftovers(&mut self, all: bool) -> Result<()> {
        self.left.clear();
        let mut tables = vec!["ProkopTable"];
        if all {
            tables.extend(["ProkopTorrServerDirect", "ProkopKillswitch"]);
            tables.extend(DPI);
            if read(self.root.join("etc/crontabs/root"))
                .lines()
                .any(|line| {
                    [
                        "list-update",
                        "subscription-update",
                        "component-update-check",
                        "autotune",
                        "notify",
                    ]
                    .iter()
                    .any(|name| line.contains(&format!("# prokop-{name}")))
                })
            {
                self.left.push((
                    "cron".into(),
                    "lines marked # prokop- in /etc/crontabs/root".into(),
                ));
            }
            if self.root.join(LOADER).exists() {
                self.left
                    .push(("loader".into(), format!("kill-switch loader /{LOADER}")));
            }
            if fs::symlink_metadata(self.root.join(BACKUP)).is_ok_and(|p| p.is_file()) {
                self.left
                    .push(("backup".into(), format!("configuration backup /{BACKUP}")));
            }
        }
        for table in tables {
            if self.table(table) {
                self.left
                    .push((format!("table:{table}"), format!("nft table inet {table}")));
            }
        }
        for family in ["4", "6"] {
            if self.tool("ip")
                && output("ip", &[&format!("-{family}"), "rule", "show"])
                    .lines()
                    .any(own_rule)
            {
                self.left
                    .push((format!("rule:{family}"), format!("IPv{family} rule 105")));
            }
        }
        if !self.left.is_empty() {
            let prefix = if all {
                "Prokop was removed, but this is still in place"
            } else {
                "Prokop is still active after its stop. Nothing was removed"
            };
            return Err(invalid(format!(
                "{prefix}: {}",
                self.left
                    .iter()
                    .map(|i| i.1.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        Ok(())
    }
}
