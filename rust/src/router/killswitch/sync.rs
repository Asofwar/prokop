use super::*;

fn acquired(path: &Path, attempts: u64) -> bool {
    if ensure_parent(path).is_err() {
        return false;
    }
    let pid = std::process::id().to_string();
    for i in 0..attempts {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(500));
        }
        if lock::acquire(path, &pid) {
            return true;
        }
    }
    false
}
struct Guard<'a> {
    ks: &'a Switch<'a>,
    reload: bool,
    own: bool,
    apply: bool,
    path: PathBuf,
}
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        let pid = std::process::id().to_string();
        if self.own {
            lock::release(&self.path, &pid);
        }
        if self.reload {
            lock::release(&self.ks.reload, &pid);
            let pending = env_or(
                "PROKOP_PENDING_RELOAD_FILE",
                &state_dir().join("reload.pending").to_string_lossy(),
            );
            if self.apply && exists(&pending) {
                silent(&mut self.ks.router.module(
                    "service/state",
                    &[
                        "run-pending-reload-if-requested",
                        &pending,
                        &env_or("PROKOP_SERVICE_INIT", "/etc/init.d/prokop"),
                    ],
                ));
            }
        }
    }
}
fn fail(message: impl Into<String>) -> Value {
    json!({"ok":false,"error":message.into()})
}
fn config_path(settings: &Value) -> String {
    settings.opt("config_path", "/etc/sing-box/config.json")
}

impl Switch<'_> {
    pub(super) fn operation(&self, args: &[&str]) -> Result<u8> {
        let mode = arg(args, 0);
        let follow = mode == "follow-stopped-config";
        let held = mode == "postinst"
            || ((mode == "sync" || follow) && arg(args, 2) == "reload-lock-held");
        let force = mode == "release";
        let mut attempts = interval("LOCK_ATTEMPTS", 120);
        let mut outdated = false;
        if follow {
            let sections = self.sections()?;
            let protecting = sections.iter().any(protected);
            outdated = protecting
                && self.exempt.exists()
                && self
                    .valid_exempt()
                    .is_none_or(|d| d.s("fingerprint") != fingerprint(&sections));
            if (protecting && !outdated) || !self.present() {
                return Ok(0);
            }
            attempts = attempts.min(10);
        }
        let reload = !held && acquired(Path::new(&self.reload), attempts);
        if !held && !reload && !force {
            ks_log(
                "warn",
                "Prokop is starting, stopping or reloading; the kill-switch was not changed",
            );
            return Err(Failure(1,"Prokop is starting, stopping or reloading; try the kill-switch operation again when it is done".into()));
        }
        let path = state_dir().join("killswitch.lock");
        let own = acquired(&path, attempts);
        let _guard = Guard {
            ks: self,
            reload,
            own,
            apply: matches!(mode, "sync" | "disable"),
            path,
        };
        if !own && !force {
            ks_log("error", "another kill-switch operation is still running");
            return Err(Failure(
                1,
                "Another kill-switch operation is still running".into(),
            ));
        }
        if !own || (!held && !reload) {
            ks_log(
                "warn",
                "a lock is still held; removing the protection anyway",
            );
        }
        match mode {
            "postinst" => Ok(self.postinst()),
            "disable" | "release" => {
                let reason = field_or(
                    args,
                    1,
                    if force {
                        "removed with the package"
                    } else {
                        "disabled on request"
                    },
                );
                let old = self.can_release(reason == "package removal", true);
                Ok(u8::from(!self.teardown(reason, old)))
            }
            _ if outdated => Ok(u8::from(
                !self.drop_exempt("the exemption changed while Prokop is stopped"),
            )),
            _ => {
                let reason = field_or(
                    args,
                    1,
                    if follow {
                        "reload while Prokop is stopped"
                    } else {
                        "manual"
                    },
                );
                self.sync(reason, !held && !follow).or_else(|e| {
                    let detail = if e.1.is_empty() {
                        "configuration or service adapter failed"
                    } else {
                        &e.1
                    };
                    Ok(self.error(
                        &format!("unexpected failure: {detail}"),
                        "unexpected",
                        json!({"detail":detail}),
                    ))
                })
            }
        }
    }
    fn drop_exempt(&self, reason: &str) -> bool {
        if !self.exempt.exists() {
            return true;
        }
        let mut ok = discard(&self.exempt);
        if self.chain().is_some_and(|s| !watch::tag(&s).is_empty()) {
            ok &= self.redirect(false, None);
        }
        if service_status() {
            ok &= service(&["start"]);
        }
        ks_log(
            if ok { "info" } else { "error" },
            &format!("excluded devices resolve through the shared DNS block list again: {reason}"),
        );
        ok
    }
    fn behind(&self, manual: bool) -> Option<&'static str> {
        let pending = env_or(
            "PROKOP_RUNTIME_LISTS_PENDING_FILE",
            &state_dir().join("runtime-lists.pending").to_string_lossy(),
        );
        if exists(pending) {
            return Some("Prokop has not applied the list generation of its configuration yet");
        }
        if !manual {
            return None;
        }
        let file = env_or(
            "PROKOP_RELOAD_STATE_FILE",
            &state_dir().join("reload-state").to_string_lossy(),
        );
        let saved = fs::read_to_string(file).ok()?;
        let tmp = Temp::new().ok()?;
        if !silent(
            &mut self
                .router
                .module("service/state", &["capture-reload-state", &tmp.0, "1"]),
        ) {
            return None;
        }
        let current = fs::read_to_string(&tmp.0).ok()?;
        ["nft_signature", "list_signature"]
            .iter()
            .any(|k| {
                state::value(&saved, k).unwrap_or_default()
                    != state::value(&current, k).unwrap_or_default()
            })
            .then_some(
                "the configuration changed since Prokop last applied it; reload Prokop first",
            )
    }
    fn retain_privacy(&self, sections: &[Value], release: bool) -> Option<bool> {
        let mut domains = vec![];
        let mut seen = HashSet::new();
        for s in sections.iter().filter(|s| protected(s)) {
            for name in s["__inputs"]
                .items("privacy")
                .iter()
                .filter_map(Value::as_str)
            {
                if seen.insert(name) {
                    domains.push(name);
                }
            }
        }
        if domains.is_empty() {
            return None;
        }
        let saved = fs::read_to_string(&self.blocked).ok();
        let standby = fs::read_to_string(&self.standby).ok();
        if saved.is_none() && self.blocked.exists() || standby.is_none() && self.standby.exists() {
            return Some(false);
        }
        let update = |body: &str| {
            let mut out = String::new();
            let mut present = HashSet::new();
            for line in body.lines().filter(|s| !s.is_empty()) {
                if let Some(s) = line.strip_prefix("server=/") {
                    if let Some(ex) = s.strip_suffix("/#") {
                        let ex = ex.to_ascii_lowercase();
                        if std::iter::successors(Some(ex.as_str()), |n| {
                            n.split_once('.').map(|(_, p)| p)
                        })
                        .any(|n| seen.contains(n))
                        {
                            continue;
                        }
                    }
                    if let Some(n) = s.strip_suffix('/') {
                        if seen.contains(n) {
                            present.insert(n);
                        }
                    }
                }
                out.push_str(line);
                out.push('\n');
            }
            for name in &domains {
                if !present.contains(name) {
                    out.push_str(&format!("server=/{name}/\n"));
                }
            }
            out
        };
        let primary = update(saved.as_deref().unwrap_or_default());
        let mut ok = true;
        if saved.as_ref() != Some(&primary) {
            ok &=
                self.drop_exempt("privacy domains changed while the DNS block list was incomplete");
            ok &= save(&self.blocked, &primary);
        }
        let backup = standby.as_deref().map(update);
        ok &= atomic(&self.standby, backup.as_ref().unwrap_or(&primary));
        Some(self.refresh(release) && ok)
    }
    fn dns(&self, data: &Value, config: &Value, names_protected: &[String], old: bool) -> Value {
        let settings = &data["settings"];
        if settings.on("dont_touch_dhcp") {
            for file in [&self.blocked, &self.standby, &self.exempt] {
                remove_file(file);
            }
            self.refresh(old);
            return json!({"ok":true,"managed":false,"warning":"dnsmasq is not managed by Prokop (dont_touch_dhcp); protected domains are guarded by nftables and FakeIP only"});
        }
        if !config.is_object() {
            return fail(format!(
                "sing-box config {} is not readable",
                config_path(settings)
            ));
        }
        let missing = unrouted(config, names_protected);
        if !missing.is_empty() {
            return fail(format!("protected section(s) {} not routed by the running Prokop yet (subscription not loaded), so their domains are unknown",missing.join(", ")));
        }
        let sections = data.items("sections");
        let mut renderer = render::Renderer::new(config);
        let mut primary = renderer.render(
            names_protected,
            &[],
            &HashSet::new(),
            sections.iter().any(exempted),
        );
        if !primary.on("ok") {
            return fail(format!("DNS block list: {}", primary.s("error")));
        }
        let all = names(sections, vpn);
        let optional = all
            .iter()
            .filter(|n| !names_protected.contains(*n))
            .cloned()
            .collect::<Vec<_>>();
        // A protected-only installation needs no second traversal or copy.
        let standby = if optional.is_empty() {
            Value::Null
        } else {
            renderer.render(&all, &optional, &HashSet::new(), false)
        };
        if !standby.is_null() {
            if !standby.on("ok") {
                primary["standby_error"] = standby["error"].clone();
            } else if standby.number("unreadable", 0) > 0 {
                primary["standby_unreadable"]=format!("{} rules of other VPN sections have lists that cannot be read ({}); their names are not blocked",standby["unreadable"],standby.s("unreadable_error")).into();
            }
            let more = standby.number("client_limited", 0) - primary.number("client_limited", 0);
            if standby.on("ok") && more > 0 {
                primary["standby_client_limited"] = more.into();
            }
        }
        renderer.prune();
        let content = primary["content"].as_str().unwrap_or_default();
        if !save(&self.blocked, content) {
            return fail(format!("could not write {}", self.blocked.display()));
        }
        let backup = if standby.on("ok") {
            standby["content"].as_str().unwrap_or(content)
        } else {
            content
        };
        if !atomic(&self.standby, backup) {
            primary["standby_error"] = format!("could not write {}", self.standby.display()).into();
        }
        drop(standby);
        self.sync_exempt(data, config, names_protected, &mut renderer, &mut primary);
        if !self.refresh(old) {
            return fail("dnsmasq could not be refreshed");
        }
        remove(&mut primary, "content");
        primary["managed"] = true.into();
        primary
    }
    fn sync(&self, reason: &str, manual: bool) -> Result<u8> {
        let data = self
            .router
            .data("network", json!({"dhcp":true,"privacy":true}))?;
        let sections = data.items("sections");
        let protected_names = names(sections, protected);
        if protected_names.is_empty() {
            let old = self.can_release(true, false);
            if !old && !self.present() {
                return Ok(0);
            }
            let mut db = self.router.cursor()?;
            if !db.check(json!(["load", uci::package()]))?
                || !db.exists(&format!("{}.settings", uci::package()))?
            {
                self.drop_exempt("the Prokop configuration could not be read");
                return Ok(self.error(
                    "the Prokop configuration could not be read; keeping the previous protection",
                    "config_unreadable",
                    json!({}),
                ));
            }
            return Ok(u8::from(
                !self.teardown("no section has the kill-switch enabled", old),
            ));
        }
        if !table(&self.live) {
            return Ok(self.error(
                &format!(
                    "Prokop runtime table {} is not present; keeping the previous protection",
                    self.live
                ),
                "runtime_table_missing",
                json!({"table":self.live}),
            ));
        }
        if let Some(why) = self.behind(manual) {
            if manual {
                eprintln!("Kill-switch not refreshed: {why}");
            }
            return Ok(self.error(
                &format!("{why}; keeping the previous protection"),
                "runtime_behind",
                json!({"detail":why}),
            ));
        }
        let config = read_json(config_path(&data["settings"]));
        let summary = match self.apply(&data, sections.iter().any(exempted)) {
            Ok(v) => v,
            Err(why) => {
                return Ok(self.error(
                    &format!("{why}; keeping the previous protection"),
                    "nft_failed",
                    json!({"detail":why}),
                ))
            }
        };
        if !sections
            .iter()
            .any(|s| s["dns_mode"] == "native" && s.flag("enabled", true) && s.on("kill_switch"))
            && !policy::remove_native()
        {
            return Ok(self.error("Could not retire Native guard", "nft_failed", json!({})));
        }
        policy::retire();
        let mut state = json!({"active":true,"reason":reason,"updated_at":now().as_secs(),"sections":protected_names,
            "rule_sections":summary.items("rule_sections"),"set_elements":summary.number("set_elements",0),
            "warnings":[],"warning_codes":[],"last_error":"","last_error_code":null,"last_error_at":0});
        let old = self.can_release(true, false);
        if old && !policy::release_policy() {
            warning(
                &mut state,
                "the Forkop kill-switch policy ForkopKillswitch could not be removed completely",
                "legacy_nft_incomplete",
                json!({"product":"Forkop","table":"ForkopKillswitch"}),
            );
        }
        let dns = self.dns(&data, &config, &protected_names, old);
        if old {
            self.release_files();
        }
        if dns.on("ok") {
            state["dns"] = dns_summary(&dns);
            if !dns.s("warning").is_empty() {
                warning(
                    &mut state,
                    &dns.s("warning"),
                    "dns_warning",
                    json!({"detail":dns["warning"]}),
                );
            }
            if dns.on("managed") {
                dns_warnings(&mut state, &dns, &self.dns_status());
            }
        } else {
            let detail = dns.s("error");
            let (code, msg) = match self.retain_privacy(sections, old) {
                None => (
                    "dns_list_failed",
                    "; the previous DNS block list stays in place",
                ),
                Some(true) => (
                    "privacy_dns_retained",
                    ". Previous blocks and privacy domains are retained",
                ),
                Some(false) => (
                    "privacy_dns_failed",
                    ". Could not save all privacy domains for offline DNS protection",
                ),
            };
            warning(
                &mut state,
                &format!("{detail}{msg}"),
                code,
                json!({"detail":detail}),
            );
            state["dns"] = object(self.state()["dns"].take());
        }
        if !self.store(&mut state) {
            ks_log("error", "could not save the active kill-switch state");
        }
        if !service(&["enable", "start"]) {
            warning(&mut state,"the kill-switch service could not be started; DNS will not fail over to the standby resolver if sing-box dies","service_start_failed",json!({}));
            self.store(&mut state);
        }
        log(
            "info",
            &format!(
                "Kill-switch protection refreshed for {} ({reason})",
                protected_names.join(", ")
            ),
        );
        for line in state.items("warnings") {
            ks_log("warn", &text(line));
        }
        Ok(0)
    }
}

fn warning(state: &mut Value, why: &str, code: &str, mut fields: Value) {
    fields["code"] = code.into();
    array(&mut state["warnings"]).push(why.into());
    array(&mut state["warning_codes"]).push(fields);
}
fn dns_summary(d: &Value) -> Value {
    let mut result = json!({"managed":d.on("managed"),"sections":object(d["sections"].clone())});
    for key in [
        "domains",
        "exceptions",
        "shadowed",
        "invalid",
        "uncovered_keyword",
        "uncovered_regex",
        "uncovered_inverted",
        "client_limited",
        "excluded_devices",
    ] {
        result[key] = d.number(key, 0).into();
    }
    if d.number("excluded_exempt", 0) > 0 {
        result["excluded_exempt"] = d["excluded_exempt"].clone();
    }
    if d.number("exempt_groups", 0) > 0 {
        result["exempt_groups"] = d["exempt_groups"].clone();
        result["exempt_sig"] = d["exempt_sig"].clone();
    }
    result
}
fn dns_warnings(state: &mut Value, d: &Value, status: &Value) {
    let [k, r, i] =
        ["uncovered_keyword", "uncovered_regex", "uncovered_inverted"].map(|key| d.number(key, 0));
    if k + r + i > 0 {
        warning(state,&format!("{k} keyword, {r} regex and {i} inverted domain matchers cannot be enforced through DNS while Prokop is stopped"),"uncovered_matchers",json!({"keyword":k,"regex":r,"inverted":i}));
    }
    let n = d.number("client_limited", 0);
    if n > 0 {
        warning(state,&format!("{n} domains of client-limited rules are not blocked through DNS (it is shared by all clients); only their IP lists and FakeIP answers are blocked while Prokop is stopped"),"client_limited",json!({"count":n}));
    }
    for (key,code,prefix) in [
        ("standby_error","standby_scope","the standby resolver for a dead sing-box blocks the protected names only, not those of the other VPN sections: "),
        ("standby_unreadable","standby_unreadable","the standby resolver for a dead sing-box: ")
    ]{
        let detail=d.s(key);
        if !detail.is_empty(){warning(state,&format!("{prefix}{detail}"),code,json!({"detail":detail}));}
    }
    let n = d.number("standby_client_limited", 0);
    if n > 0 {
        warning(state,&format!("{n} domains of device-limited rules of other VPN sections are not blocked by the standby resolver for a dead sing-box (DNS is shared by all clients)"),"standby_client_limited",json!({"count":n}));
    }
    let n = d.number("excluded_devices", 0);
    if n > 0 {
        warning(state,&format!("{n} domains of rules with excluded devices are blocked through DNS for the excluded devices as well (it is shared by all clients) while Prokop is stopped"),"excluded_devices",json!({"count":n}));
    }
    for detail in d.items("exempt_warnings") {
        warning(state, &text(detail), "exempt", json!({"detail":detail}));
    }
    let file = status.s("serversfile");
    if status.on("conflict") {
        warning(
            state,
            &format!("dnsmasq already uses servers file {file}; DNS protection is not attached"),
            "dnsmasq_conflict",
            json!({"file":file}),
        );
    } else if status.on("legacy_attached") {
        warning(state,&format!("dnsmasq still uses the Forkop kill-switch servers file {file}, kept while Forkop is installed or active; DNS protection is not attached"),"dnsmasq_legacy",json!({"product":"Forkop","file":file}));
    }
}
