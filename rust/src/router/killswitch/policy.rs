use super::*;

const OLD_TABLE: &str = "ForkopKillswitch";
const OLD_INIT: &str = "/etc/init.d/forkop";
const OLD_SERVERS: &str = "/etc/forkop/killswitch/dnsmasq.servers";
const OLD_DIR: &str = "/etc/forkop/killswitch";
const OLD_INCLUDE: &str = "/usr/share/nftables.d/ruleset-post/90-forkop-killswitch.nft";
const OLD_KEEP: &str = "/lib/upgrade/keep.d/forkop-killswitch";
const NATIVE: &str = "ProkopNativeGuard";
const OLD_GUARD: &str = "ForkopVpnGuard";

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

fn native_guard() -> bool {
    output("nft", &["list", "chain", "inet", NATIVE, "guard"]).contains("chain guard {")
}
pub(super) fn remove_native() -> bool {
    !native_guard() || quiet("nft", &["delete", "table", "inet", NATIVE])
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
        let active = legacy_active();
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
    pub(super) fn present(&self) -> bool {
        [
            &self.policy,
            &self.include,
            &self.blocked,
            &self.standby,
            &self.exempt,
        ]
        .iter()
        .any(|p| p.exists())
            || self.state()["active"] == true
            || table(&self.table)
            || native_guard()
            || table(OLD_GUARD)
    }
    pub(super) fn teardown(&self, reason: &str, old: bool) -> bool {
        service(&["stop", "disable"]);
        let mut ok = remove_native();
        ok &= discard(&self.policy);
        ok &= discard(&self.include);
        ok &= drop_table(&self.table);
        retire();
        if old {
            ok &= release_policy();
        }
        remove_file(&self.blocked);
        remove_file(&self.standby);
        ok &= discard(&self.exempt);
        resolver::prune(&cache_dir(), &HashSet::new());
        ok &= self.refresh(old);
        if old {
            ok &= self.release_files();
        }
        let time = now().as_secs();
        self.store(
            &mut json!({"active":false,"reason":reason,"updated_at":time,
            "last_error":if ok{""}else{"protection could not be removed completely"},
            "last_error_code":if ok{Value::Null}else{json!({"code":"teardown_incomplete"})},
            "last_error_at":if ok{0}else{time}}),
        );
        log(
            if ok { "info" } else { "error" },
            &format!("Kill-switch protection removed: {reason}"),
        );
        ok
    }
    pub(super) fn counters(&self) -> Value {
        let mut result = json!({});
        let raw = output(
            "nft",
            &["-j", "list", "counters", "table", "inet", &self.table],
        );
        let data: Value = serde_json::from_str(&raw).unwrap_or_default();
        for item in data.items("nftables") {
            let c = &item["counter"];
            if let Some(key) = c.s("name").strip_prefix("ks_") {
                result[key] = json!({"packets":c.number("packets",0),"bytes":c.number("bytes",0)});
            }
        }
        result
    }
    pub(super) fn apply(&self, data: &Value, exempt: bool) -> std::result::Result<Value, String> {
        let tmp = Temp::new().map_err(|_| "mktemp failed".to_owned())?;
        let args = [
            &*self.live,
            &*self.table,
            &*tmp.0,
            &env_or("SB_FAKEIP_INET4_RANGE", FAKEIP_IPV4),
            &env_or("SB_FAKEIP_INET6_RANGE", FAKEIP_IPV6),
        ];
        let summary = nft::protection(data, &args);
        if summary["ok"] != true {
            let why = summary.s("error");
            return Err(format!(
                "nft render failed: {}",
                if why.is_empty() {
                    "unknown error"
                } else {
                    &why
                }
            ));
        }
        if exempt {
            let t = format!("inet {} ks_exempt_guard", self.table);
            let lines=format!("add chain {t} {{ type filter hook input priority -1; policy accept; }}\nadd rule {t} iifname != \"lo\" meta l4proto {{ tcp, udp }} th dport {}-{} ct direction original ct status & dnat == 0 drop\n",exempt_port(0),exempt_port(MAX_GROUPS-1));
            OpenOptions::new()
                .append(true)
                .open(&tmp.0)
                .and_then(|mut f| f.write_all(lines.as_bytes()))
                .map_err(|_| {
                    "could not add the guard of the resolvers of excluded devices".to_owned()
                })?;
        }
        if !quiet("nft", &["-c", "-f", &tmp.0]) {
            return Err("rendered kill-switch policy failed nft validation".into());
        }
        if !quiet("nft", &["-f", &tmp.0]) {
            return Err("kill-switch policy could not be applied".into());
        }
        if !fs::read_to_string(&tmp.0).is_ok_and(|s| save(&self.policy, &s)) {
            return Err(format!(
                "could not save {}; the live policy is active until the next firewall reload",
                self.policy.display()
            ));
        }
        remove_file(&self.include);
        Ok(summary)
    }
    pub(super) fn postinst(&self) -> u8 {
        let include = fs::read_to_string(&self.include).ok();
        let state = self.state();
        if let Some(content) = include.as_ref().filter(|s| !s.is_empty()) {
            if !save(&self.policy, content) {
                return self.error(
                    &format!("could not adopt {}", self.include.display()),
                    "legacy_adopt_failed",
                    json!({"file":self.include}),
                );
            }
        } else if self.saved() && state.number("format", 0) < 2 && state["active"] == false {
            if !discard(&self.policy) {
                return self.error(
                    "could not remove the saved policy the first kill-switch build had removed",
                    "legacy_saved_policy",
                    json!({}),
                );
            }
            ks_log("info","the saved policy predates its removal by the first kill-switch build and is removed");
        }
        if include.is_some() {
            remove_file(&self.include);
        }
        if self.saved() {
            service(&["enable"]);
        }
        if service_status() {
            service(&["restart"]);
        }
        0
    }
}
