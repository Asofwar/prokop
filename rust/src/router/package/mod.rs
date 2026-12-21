//! OpenWrt package transitions. Upgrade, downgrade and removal have
//! different ownership rules for DNS, interception and the kill-switch.
mod legacy_guard;
mod remove;
mod restore;
use super::*;
use std::os::unix::fs::symlink;

const INITD: &str = "service/initd";
const USER_STOP:&str="Prokop was not started after the package upgrade: it was stopped by the user during the upgrade; start it to run it again";
struct Package<'a> {
    router: &'a Router,
    init: String,
    tables: String,
    upgrade: String,
    kill: String,
    direct: String,
    torr: String,
    rc: PathBuf,
    watch: String,
    test: bool,
}
fn report(level: &str, message: &str) {
    eprintln!("{message}");
    log(level, message)
}
fn sing_box(path: &str) -> bool {
    matches!(process::base(path), "sing-box" | "sing-box (deleted)")
}

impl<'a> Package<'a> {
    fn new(router: &'a Router) -> Self {
        Self {
            router,
            init: env_or("PROKOP_INIT", "/etc/init.d/prokop"),
            tables: env_or("PROKOP_RT_TABLES", "/etc/iproute2/rt_tables"),
            upgrade: env_or(
                "PROKOP_PACKAGE_UPGRADE_STATE",
                "/tmp/prokop-package-was-running",
            ),
            kill: "killswitch/runtime".into(),
            direct: env_or(
                "PROKOP_TORRSERVER_DIRECT_INIT",
                "/etc/init.d/prokop-torrserver-direct",
            ),
            torr: env_or("PROKOP_TORRSERVER_INIT", "/etc/init.d/prokop-torrserver"),
            rc: env_or("PROKOP_RC_D_DIR", "/etc/rc.d").into(),
            watch: env_or("PROKOP_FW_WATCH_INIT", "/etc/init.d/prokop-fw-watch"),
            test: !env_or("PROKOP_PACKAGE_TEST_MODE", "").is_empty(),
        }
    }
    fn call(&self, module: &str, args: &[&str]) -> bool {
        self.router.check(module, args)
    }
    fn setting(&self, name: &str) -> String {
        self.router
            .cursor()
            .and_then(|mut c| c.get(&format!("{}.settings.{name}", uci::package())))
            .unwrap_or_default()
    }
    fn strip_tables(&self, prokop: bool) -> bool {
        let Ok(data) = fs::read_to_string(&self.tables) else {
            return true;
        };
        let legacy = !compat::installed();
        let mut changed = false;
        let mut kept = Vec::new();
        for line in data.split('\n') {
            let mut words = line.split_ascii_whitespace();
            let id = words.next();
            let name = words.next();
            if id == Some("105")
                && ((prokop && name == Some("prokop")) || (legacy && name == Some(compat::NAME)))
            {
                changed = true
            } else {
                kept.push(line)
            }
        }
        !changed || durable(&self.tables, kept.join("\n"), 0o644).is_ok()
    }
    fn legacy_cleanup(&self) -> bool {
        if compat::installed() {
            return true;
        }
        let cleaned = self.remove_legacy_guard().unwrap_or(false);
        self.strip_tables(false) && cleaned
    }
    fn luci(&self) -> Result<bool> {
        let patterns = env_or(
            "PROKOP_LUCI_CACHE_GLOBS",
            "/var/luci-indexcache* /tmp/luci-indexcache*",
        );
        for pattern in patterns.split_ascii_whitespace() {
            if let Some(base) = pattern.strip_suffix('*') {
                for path in children_with_prefix(Path::new(base), "") {
                    remove_file(path)
                }
            } else {
                remove_file(pattern)
            }
        }
        if !self.test {
            if exists("/etc/init.d/rpcd") {
                quiet("/etc/init.d/rpcd", &["reload"]);
            }
            log("info", "Package defaults applied")
        }
        Ok(true)
    }
}
// Both opkg and apk use the same transaction. Feed reconciliation is
// advisory. Always consume the previous running state and preserve the
// first failure, including the original migration exit code.
fn install(router: &Router) -> u8 {
    let mut status = router.invoke("service/package", &["restore-config"]);
    if status == 0 {
        status = router.invoke("config/migration", &["migrate"]);
    }
    let feeds = router.invoke("service/feeds", &["reconcile-postinst"]);
    if feeds != 0 {
        log(
            "warn",
            &format!("Package mirror migration failed (status {feeds})"),
        );
    }
    let restored = router.invoke("service/package", &["postinst"]);
    if status == 0 {
        restored
    } else {
        status
    }
}

pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let pkg = Package::new(router);
    let ok=match arg(args,0){
        "install"|"prerm"|"postinst"|"restore-config" if !env_or("IPKG_INSTROOT","").is_empty()=>true,
        "install"=>return Ok(install(router)),
        "prerm"=>pkg.prerm(arg(args,1),arg(args,2)),
        "postinst"=>pkg.postinst()?,
        "restore-config"=>restore::missing_config(),
        "remove-rt-tables-entry"=>pkg.strip_tables(true),
        "luci-postinst"=>pkg.luci()?,
        "legacy-vpn-guard-cleanup"=>pkg.remove_legacy_guard()?,
        "legacy-cleanup"=>pkg.legacy_cleanup(),
        "sing-box-exe-path-fixture"=>sing_box(arg(args,1)),
        _=>return Err(Failure(1,"Usage: service/package <install|prerm|postinst|remove-rt-tables-entry|luci-postinst|legacy-cleanup>".into()))
    };
    Ok(u8::from(!ok))
}
