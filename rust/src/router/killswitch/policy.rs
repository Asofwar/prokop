use super::*;

const NATIVE: &str = "ProkopNativeGuard";
fn native_guard() -> bool {
    output("nft", &["list", "chain", "inet", NATIVE, "guard"]).contains("chain guard {")
}
pub(super) fn remove_native() -> bool {
    !native_guard() || quiet("nft", &["delete", "table", "inet", NATIVE])
}
impl Switch<'_> {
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
            || table(compat::OLD_GUARD)
    }
    pub(super) fn teardown(&self, reason: &str, old: bool) -> bool {
        service(&["stop", "disable"]);
        let mut ok = remove_native();
        ok &= discard(&self.policy);
        ok &= discard(&self.include);
        ok &= drop_table(&self.table);
        previous::retire();
        if old {
            ok &= previous::release_policy();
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
