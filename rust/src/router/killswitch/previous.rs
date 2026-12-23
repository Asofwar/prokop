//! Transfer the previous installation's protection without a gap.
use super::*;
use compat::{
    path as legacy, INIT as OLD_INIT, OLD_DIR, OLD_GUARD, OLD_INCLUDE, OLD_KEEP, OLD_SERVERS,
    OLD_TABLE,
};
/// The source package's removal hook must not release persistent protection.
/// The small keep file belongs to the package and can disappear on removal.
/// Journal it with the import, so retry after an interrupted removal is safe.
#[derive(Default, serde::Deserialize, serde::Serialize)]
pub(in crate::router) struct PreviousGuard {
    active: bool,
    keep: Option<Vec<u8>>,
}
impl PreviousGuard {
    pub(in crate::router) fn capture() -> io::Result<Self> {
        let active = listed_table(OLD_TABLE);
        let file = legacy(OLD_KEEP);
        let keep =
            if Path::new(&legacy(OLD_INCLUDE)).try_exists()? && Path::new(&file).try_exists()? {
                let meta = fs::symlink_metadata(&file)?;
                if !meta.is_file() || meta.len() > 65536 {
                    return Err(io::Error::other("Invalid previous sysupgrade keep file"));
                }
                Some(fs::read(file)?)
            } else {
                None
            };
        Ok(Self { active, keep })
    }

    pub(in crate::router) fn before_removal(&self, installed: bool) -> io::Result<()> {
        if self.active && !listed_table(OLD_TABLE) {
            return Err(io::Error::other(
                "Previous kill-switch disappeared during migration",
            ));
        }
        if installed {
            // Only after committing to removal. Old prerm releases the table
            // when this file exists. Never load or run the obsolete module.
            let entry = legacy("/usr/lib/forkop/killswitch/runtime.uc");
            match fs::remove_file(entry) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        if quiet("nft", &["list", "chain", "inet", OLD_TABLE, "ks_dns"]) {
            if !quiet("nft", &["flush", "chain", "inet", OLD_TABLE, "ks_dns"]) {
                return Err(io::Error::other("Cannot detach previous DNS redirect"));
            }
            watch::clear_dns();
        }
        Ok(())
    }

    pub(in crate::router) fn after_removal(&self) -> io::Result<()> {
        if let Some(data) = &self.keep {
            let file = PathBuf::from(legacy(OLD_KEEP));
            if !file.try_exists()? && Path::new(&legacy(OLD_INCLUDE)).try_exists()? {
                fs::create_dir_all(file.parent().unwrap())?;
                durable(file, data, 0o644)?;
            }
        }
        if self.active && !listed_table(OLD_TABLE) {
            return Err(io::Error::other(
                "Previous kill-switch did not survive package removal",
            ));
        }
        Ok(())
    }
}

pub(super) fn retire() {
    drop_table(OLD_GUARD);
}
pub(super) fn release_policy() -> bool {
    let init = legacy("/etc/init.d/forkop-killswitch");
    if exists(&init) {
        quiet(&init, &["stop"]);
        quiet(&init, &["disable"]);
    } else {
        quiet(
            "ubus",
            &[
                "call",
                "service",
                "delete",
                &json_text(&json!({"name":"forkop-killswitch"})),
            ],
        );
    }
    let active = listed_table(OLD_TABLE);
    if active {
        quiet("nft", &["flush", "chain", "inet", OLD_TABLE, "ks_dns"]);
        watch::clear_dns();
    }
    let mut ok = discard(legacy(OLD_INCLUDE));
    ok &= discard(legacy(OLD_KEEP));
    if active {
        ok &= quiet("nft", &["delete", "table", "inet", OLD_TABLE]);
    }
    if ok {
        ks_log(
            "info",
            "the Forkop kill-switch policy ForkopKillswitch was removed",
        );
    }
    ok
}
impl Switch<'_> {
    fn legacy_attached(&self) -> bool {
        self.router
            .cursor()
            .is_ok_and(|mut db| resolver::option(&mut db, "serversfile") == legacy(OLD_SERVERS))
    }
    pub(super) fn legacy_status(&self) -> Value {
        json!({"installed":exists(legacy(OLD_INIT)),"active":listed_table(OLD_TABLE),"persistent":exists(legacy(OLD_INCLUDE)),
            "keep":exists(legacy(OLD_KEEP)),"dns_attached":self.legacy_attached(),"state_dir":exists(legacy(OLD_DIR))})
    }
    pub(super) fn can_release(&self, strict: bool, notify: bool) -> bool {
        let old = self.legacy_status();
        if !["active", "persistent", "keep", "dns_attached", "state_dir"]
            .iter()
            .any(|k| old.on(k))
        {
            return false;
        }
        let active = compat::active();
        if active || strict && old.on("installed") {
            if notify {
                ks_log(
                    "warn",
                    &format!(
                        "the Forkop kill-switch stays in place: Forkop is still {}",
                        if active { "active" } else { "installed" }
                    ),
                );
            }
            return false;
        }
        true
    }
    pub(super) fn release_files(&self) -> bool {
        let dir = legacy(OLD_DIR);
        if self.legacy_attached() {
            ks_log(
                "warn",
                &format!("dnsmasq still uses {}; keeping {dir}", legacy(OLD_SERVERS)),
            );
            return false;
        }
        if !remove_tree(&dir) {
            return false;
        }
        remove_tree(legacy("/tmp/forkop-killswitch"));
        let _ = fs::remove_dir(legacy("/etc/forkop"));
        true
    }
}
