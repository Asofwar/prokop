use super::*;
fn package() -> String {
    Path::new(&config_file())
        .file_name()
        .map_or_else(|| "prokop".into(), |n| n.to_string_lossy().into_owned())
}
pub(super) fn cron(enabled: bool) -> Value {
    let line = format!(
        "*/15 * * * * {} autotune_if_due >/dev/null 2>&1",
        prokop_bin()
    );
    let v = cron_line::rewrite_in(
        &env_or("PROKOP_AUTOTUNE_CRONTAB", "crontab"),
        "# prokop-autotune",
        enabled.then_some(&line),
        &tmp_prefix("cron"),
    );
    if v["status"] == "failed" {
        let msg = match v["reason"].as_str() {
            Some("crontab_unreadable") => "the crontab cannot be read".into(),
            Some("tempfile_unavailable") => format!(
                "the new crontab could not be staged in {}",
                env_or("PROKOP_AUTOTUNE_TMPDIR", "/tmp")
            ),
            Some("crontab_failed") => "crontab failed".into(),
            Some("crontab_not_written") => {
                "the crontab was not written (is the overlay full?)".into()
            }
            Some("crontab_incomplete") => "the crontab was cut short (is the overlay full?)".into(),
            Some("crontab_changed") => "another writer changed the crontab meanwhile".into(),
            _ => v.s("reason"),
        };
        let suffix = match v["restored"].as_bool() {
            Some(true) => ". The previous crontab was put back",
            Some(false) => ". Scheduled jobs may be incomplete",
            _ => "",
        };
        log(
            "error",
            &format!(
                "Autotune: could not update its schedule line in {}: {msg}{suffix}",
                cron_line::file()
            ),
        );
    }
    v
}
pub(super) fn sync() -> Value {
    let Some(rows) = sections() else {
        return error("config_unavailable");
    };
    cron(policy::load(&rows)["policy"]["mode"] != "off")
}
fn forget(s: &mut Value, id: &str) {
    let prefix = format!("{id}__");
    if let Some(rows) = s["targets"].as_object_mut() {
        rows.retain(|name, _| name != id && !name.starts_with(&prefix));
    }
}
type Ops = Vec<(&'static str, String)>;
impl Manager<'_> {
    fn edit(&self, ops: Ops, before: &[Value]) -> Value {
        let package = package();
        let saved =
            PathBuf::from(env_or("PROKOP_AUTOTUNE_UCI_SAVEDIR", "/tmp/.uci")).join(&package);
        let pending = || fs::metadata(&saved).is_ok_and(|m| m.len() > 0);
        if pending() {
            return result("refused", "uncommitted_uci_changes");
        }
        let w = state::worker(state::load()["worker"].take());
        if self.apply_summary().on("in_progress")
            || w["state"] == "running" && w["phase"] == "applying"
        {
            return result("refused", "apply_in_progress");
        }
        let Ok(dir) = TempDir::new(&tmp_prefix("policy")) else {
            return error("tempdir_unavailable");
        };
        let file = PathBuf::from(config_file());
        let root = file.parent().unwrap_or_else(|| Path::new("."));
        let call = |op: &str, arg: &str| {
            quiet(
                &env_or("PROKOP_AUTOTUNE_UCI", "uci"),
                &[
                    "-c",
                    &root.to_string_lossy(),
                    "-t",
                    &dir.0.to_string_lossy(),
                    op,
                    arg,
                ],
            )
        };
        for (op, arg) in ops {
            if !call(op, &arg) {
                return error("uci_failed");
            }
        }
        if pending() {
            return result("refused", "uncommitted_uci_changes");
        }
        if sections().as_deref() != Some(before) {
            return result("refused", "config_changed");
        }
        if call("commit", &package) {
            json!({"status":"ok"})
        } else {
            error("uci_failed")
        }
    }
    pub(super) fn policy_set(&self, key: &str, raw: &str) -> Value {
        let value = match policy::check(key, raw) {
            Ok(v) => v,
            Err(e) => return json!({"status":"failed","reason":e,"option":key}),
        };
        let Some(rows) = sections() else {
            return error("config_unavailable");
        };
        let previous = &policy::load(&rows)["policy"];
        let package = package();
        let mut ops = vec![];
        match rows.iter().find(|s| s["name"] == "autotune") {
            None => ops.push(("set", format!("{package}.autotune=autotune"))),
            Some(s) if s["type"] != "autotune" => return error("id_in_use"),
            _ => {}
        }
        ops.push(("set", format!("{package}.autotune.{key}={}", text(&value))));
        let r = self.edit(ops, &rows);
        if r["status"] != "ok" {
            return r;
        }
        let mut cron = Value::Null;
        if key == "mode" {
            if previous[key] != value {
                self.history("autotune_mode", "success", "", "");
            }
            if value != "auto" {
                observation::end("mode_changed");
            }
            cron = sync()["status"].take();
        }
        json!({"status":"ok","option":key,"value":value,"previous":previous[key],"cron":cron})
    }
    pub(super) fn target_set(&self, args: &[&str]) -> Value {
        let id = arg(args, 1);
        if !policy::valid_id(id) {
            return error("invalid_target_id");
        }
        let host = arg(args, 2).to_ascii_lowercase();
        let enabled = match arg(args, 3) {
            "" => "1",
            s => s,
        };
        let dns = arg(args, 4);
        let tag = arg(args, 5);
        let sample = arg(args, 6);
        let mut pins = vec![];
        let list = !tag.is_empty();
        if list {
            if !host.is_empty() {
                return error("host_and_rule_set");
            }
            if !policy::valid_tag(tag) {
                return error("invalid_rule_set");
            }
            if !sample.is_empty() && policy::sample(sample).is_none() {
                return error("invalid_sample");
            }
            for p in arg(args, 7)
                .split([',', ' '])
                .map(str::trim)
                .filter(|p| !p.is_empty())
            {
                let p = p.to_ascii_lowercase();
                if !pins.contains(&p) {
                    pins.push(p);
                }
            }
            if pins.len() > policy::MAX_SAMPLE || pins.iter().any(|p| !probe::valid_host(p)) {
                return error("invalid_pin");
            }
        } else if !probe::valid_host(&host) {
            return error("invalid_host");
        }
        let (path, bytes, bps) = (arg(args, 8), arg(args, 9), arg(args, 10));
        let large = policy::large(path, bytes);
        if !bps.is_empty()
            && (policy::rate(bps).is_none() || large.as_ref().is_ok_and(Value::is_null))
        {
            return error("invalid_watch_rate");
        }
        if list && (!path.is_empty() || !bytes.is_empty()) {
            return error("large_path_needs_host");
        }
        let large = match large {
            Ok(l) => l,
            Err(e) => return error(e),
        };
        if !matches!(enabled, "1" | "0") {
            return error("invalid_enabled");
        }
        if !dns.is_empty() && !probe::ipv4(dns) {
            return error("invalid_resolver");
        }
        let Some(rows) = sections() else {
            return error("config_unavailable");
        };
        let existing = rows.iter().find(|s| s["name"] == id);
        if existing.is_some_and(|s| s["type"] != "autotune_target") {
            return error("id_in_use");
        }
        if existing.is_none()
            && rows
                .iter()
                .filter(|s| s["type"] == "autotune_target")
                .count()
                >= policy::MAX
        {
            return result("refused", "too_many_targets");
        }
        let old = existing.map_or(&Value::Null, |s| &s["options"]);
        let key = format!("{}.{id}", package());
        let mut ops = vec![
            ("set", format!("{key}=autotune_target")),
            ("set", format!("{key}.enabled={enabled}")),
        ];
        let size = if bytes.is_empty() {
            String::new()
        } else {
            large.s("min_bytes")
        };
        for (k, v) in [
            ("resolver", dns),
            ("pin", ""),
            ("watch_min_bps", bps),
            ("large_path", path),
            ("large_bytes", &size),
            ("rule_set", tag),
            ("sample", if list { sample } else { "" }),
            ("host", &host),
        ] {
            if !v.is_empty() {
                ops.push(("set", format!("{key}.{k}={v}")));
            } else if !old[k].is_null() {
                ops.push(("delete", format!("{key}.{k}")));
            }
        }
        for p in &pins {
            ops.push(("add_list", format!("{key}.pin={p}")));
        }
        let r = self.edit(ops, &rows);
        if r["status"] != "ok" {
            return r;
        }
        let changed = existing.is_some()
            && (!old.s("host").eq_ignore_ascii_case(&host)
                || old.s("rule_set") != tag
                || old.s("watch_min_bps") != bps
                || old.s("large_path") != path
                || old.s("large_bytes") != bytes);
        let ok = !changed || state::update(|s| forget(s, id));
        let mut t = json!({"id":id,"host":(!list).then_some(host),"enabled":enabled=="1","resolver":(!dns.is_empty()).then_some(dns)});
        if list {
            t["rule_set"] = tag.into();
            t["sample"] = policy::sample(sample).unwrap_or(policy::SAMPLE).into();
            t["pins"] = json!(pins);
        } else {
            if !large.is_null() {
                t["large"] = large;
            }
            if !bps.is_empty() {
                t["watch_min_bps"] = policy::rate(bps).into();
            }
        }
        recorded(json!({"status":"ok","target":t}), ok)
    }
    pub(super) fn target_remove(&self, id: &str) -> Value {
        if !policy::valid_id(id) {
            return error("invalid_target_id");
        }
        let Some(rows) = sections() else {
            return error("config_unavailable");
        };
        if !rows
            .iter()
            .any(|s| s["name"] == id && s["type"] == "autotune_target")
        {
            return error("unknown_target");
        }
        let result = self.edit(vec![("delete", format!("{}.{id}", package()))], &rows);
        if result["status"] != "ok" {
            return result;
        }
        recorded(
            json!({"status":"ok","removed":id}),
            state::update(|s| forget(s, id)),
        )
    }
}
