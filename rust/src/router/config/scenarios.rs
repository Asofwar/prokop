//! A scenario only owns the values changed by its preview. Returning
//! refuses to overwrite a later edit to any of those values.
use super::*;
type Reply = std::result::Result<Value, &'static str>;
fn inventory(db: &mut uci::Cursor) -> Result<Value> {
    let pkg = uci::package();
    let mut rows = |kind: &str| db.sections(&pkg, kind);
    let sections = rows("section");
    let tests = rows("urltest");
    let priorities = rows("priority_group");
    let levels = rows("priority_level");
    let guarded = values(&sections).iter().any(|row| row.on("kill_switch"));
    let mut result = json!({});
    for row in values(&sections) {
        let id = row.s(".name");
        let mut groups = Vec::new();
        if row["action"] == "connection" {
            let child = |s: &&Value| s["section"] == id && !s.s(".name").is_empty();
            for test in values(&tests).iter().filter(child) {
                groups.push(urltest::group(&id, &test.s(".name")))
            }
            if groups.is_empty() && row.on("urltest_enabled") {
                groups.push(urltest::group(&id, "urltest"))
            }
            for group in values(&priorities).iter().filter(child) {
                let name = group.s(".name");
                if !values(&levels)
                    .iter()
                    .any(|s| s["group"] == name && s.on("direct"))
                {
                    groups.push(out_tag(&format!("{id}-priority-{name}")))
                }
            }
        }
        let label = row.s("label");
        result[&id] = json!({
            "label":if label.is_empty(){&id}else{&label},"action":row["action"],"groups":groups,
            "protected":row.on("kill_switch"),"unsafe":guarded&&row["action"]=="bypass",
            "options":{"enabled":row["enabled"],"scenario_group":row["scenario_group"]}
        })
    }
    Ok(result)
}

fn plan(rules: &Value, entries: &Value, undo: bool) -> Reply {
    if !(1..=64).contains(&values(entries).len()) {
        return Err("invalid_scenario");
    }
    let mut changes = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for item in values(entries) {
        let id = item["id"].as_str().unwrap_or_default();
        if id.is_empty()
            || !id.bytes().all(|c| c == b'_' || c.is_ascii_alphanumeric())
            || !seen.insert(id)
            || !rules[id].is_object()
        {
            return Err("missing_or_duplicate_rule");
        }
        let rule = &rules[id];
        if item["action"] != rule["action"] {
            return Err("rule_changed");
        }
        let mut change = json!({"id":id,"action":rule["action"],"before":{},"after":{}});
        let desired = &item[if undo { "before" } else { "options" }];
        for (key, value) in desired.as_object().ok_or("invalid_options")? {
            let old = &rule["options"][key];
            if undo && old != &item["after"][key] {
                return Err("concurrent_change");
            }
            match key.as_str() {
                "enabled" => {
                    if old != value && (rule.on("protected") || rule.on("unsafe")) {
                        return Err("protected_rule");
                    }
                    if !value.is_null()
                        && !matches!(
                            value.as_str(),
                            Some("0" | "1" | "on" | "off" | "yes" | "no" | "true" | "false")
                        )
                    {
                        return Err("invalid_enabled");
                    }
                }
                "scenario_group" => {
                    if !value.is_null() && !rule.items("groups").contains(value) {
                        return Err("group_unavailable");
                    }
                }
                _ => return Err("invalid_option"),
            }
            if old != value {
                change["before"][key] = old.clone();
                change["after"][key] = value.clone()
            }
        }
        if change["after"].as_object().is_some_and(|m| !m.is_empty()) {
            changes.push(change)
        }
    }
    Ok(Value::Array(changes))
}
fn commit(router: &Router, hash: &str, changes: &Value, journal: Option<Value>) -> Reply {
    let tmp = TempDir::new("/tmp/prokop-scenario").map_err(|_| "storage_error")?;
    let file = tmp.0.join("scenario");
    let path = file.to_string_lossy();
    // Work on the previewed bytes, never on global UCI deltas. Keep
    // the rollback journal out of process arguments and shell commands.
    let input = snapshots::store::config().ok_or("config_changed")?;
    if snapshots::store::hash(&input) != hash {
        return Err("config_changed");
    }
    let mut package =
        prokop_uci::Package::parse("scenario", input.as_bytes()).ok_or("uci_failed")?;
    let mut put = |key: &str, value: Option<&str>| match value {
        Some(v) => package.set(key, v),
        None => package.get(key).is_none() || package.remove(key),
    };
    for row in values(changes) {
        for (key, value) in row["after"].as_object().into_iter().flatten() {
            if !put(&format!("{}.{key}", row.s("id")), value.as_str()) {
                return Err("uci_failed");
            }
        }
    }
    if !put(
        "settings.scenario_active",
        journal.as_ref().map(json_text).as_deref(),
    ) {
        return Err("uci_failed");
    }
    let candidate = package.export().ok_or("uci_failed")?;
    replace(&file, &candidate, 0o600).map_err(|_| "storage_error")?;
    let r = router
        .module("config/snapshots", &["apply", &path, hash])
        .output()
        .map_err(|_| "apply_failed")?;
    let result: Value = serde_json::from_slice(&r.stdout).map_err(|_| "apply_failed")?;
    if result["status"] == "success" {
        Ok(json!({"success":true}))
    } else {
        Ok(json!({"success":false,"reason":result.get("reason").unwrap_or(&result["status"])}))
    }
}

fn work(router: &Router, args: &[&str]) -> Reply {
    let dir = PathBuf::from(env_or("PROKOP_SCENARIO_DIR", "/etc/prokop/scenarios"));
    cache::private_dir(&dir).map_err(|_| "scenario_busy")?;
    let _owner = lock::Guard::try_acquire(dir.join("lock")).ok_or("scenario_busy")?;
    let file = dir.join("index.json");
    let (mode, name, payload) = (arg(args, 1), arg(args, 2), arg(args, 3));
    let hash = sha256(&config_file());
    let mut db = router.cursor().map_err(|_| "invalid_scenario")?;
    let state = db
        .get(&format!("{}.settings.scenario_active", uci::package()))
        .map_err(|_| "invalid_scenario")?;
    let active = if state.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&state).map_err(|_| "invalid_scenario")?
    };
    let until = active.number("until", 0);
    if mode == "expire" && (until <= 0 || now().as_secs() < until as u64) {
        return Ok(json!({"success":true}));
    }
    let mut saved = if exists(&file) {
        bounded_json(&file, 2 * 1024 * 1024)
    } else {
        json!({})
    };
    let count = saved.as_object().ok_or("storage_error")?.len();
    let rules = inventory(&mut db).map_err(|_| "invalid_scenario")?;
    drop(db);
    if mode == "list" {
        return Ok(json!({"success":true,"rules":rules,"saved":saved,"active":active}));
    }
    let undo = matches!(mode, "return" | "expire");
    if !undo && (name.trim().is_empty() || name.len() > 64 || name.chars().any(char::is_control)) {
        return Err("invalid_name");
    }
    let save = |v: &Value| {
        durable(&file, format!("{}\n", json_text(v)), 0o600).map_err(|_| "storage_error")?;
        Ok(json!({"success":true}))
    };
    if mode == "remove" {
        if saved[name].is_null() || active["name"] == name {
            return Err("scenario_busy");
        }
        remove(&mut saved, name);
        return save(&saved);
    }
    if undo && active.is_null() {
        return Err("no_scenario");
    }
    if !undo && !active.is_null() {
        return Err("scenario_busy");
    }
    let parsed = serde_json::from_str::<Value>(payload).unwrap_or_default();
    let entries = if undo {
        &active["changes"]
    } else if mode == "save" {
        &parsed
    } else {
        &saved[name]
    };
    let changes = plan(&rules, entries, undo)?;
    let empty = values(&changes).is_empty();
    if mode == "save" {
        if empty {
            return Err("no_change");
        }
        if !saved[name].is_null() || count >= 32 || payload.len() > 16384 {
            return Err("name_or_limit");
        }
        saved[name] = parsed;
        return save(&saved);
    }
    if hash.is_empty() || sha256(&config_file()) != hash {
        return Err("config_changed");
    }
    if uci::pending(&uci::package(), "PROKOP_UCI_SAVEDIR") || autotune::guard::held(router) {
        return Err("pending_changes");
    }
    if !undo {
        if empty {
            return Err("no_change");
        }
        if output("ubus", &["list", "session"]).trim() != "session" {
            return Err("management_unavailable");
        }
    }
    if mode == "preview" {
        return Ok(json!({"success":true,"changes":changes,"hash":hash}));
    }
    if !undo && mode != "apply" {
        return Err("invalid_action");
    }
    let seconds = parsed.number("seconds", if parsed["seconds"].is_null() { 0 } else { -1 });
    if !undo
        && (parsed["hash"] != hash
            || parsed["changes"] != changes
            || !matches!(seconds, 0 | 300 | 900 | 3600))
    {
        return Err("preview_expired");
    }
    let journal=(!undo).then(||json!({"name":name,"changes":changes,"until":if seconds>0{now().as_secs()+seconds as u64}else{0}}));
    commit(router, &hash, &changes, journal)
}
pub(in crate::router) fn expire(router: &Router) {
    let args = ["manage", "expire"];
    if let Some(mut cmd) = router.fixture("config/scenarios", &args) {
        silent(&mut cmd);
    } else {
        let _ = work(router, &args);
    }
}
pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    experiments::reply(work(router, args))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scenarios_cannot_weaken_a_protected_rule_or_undo_someone_elses_edit() {
        let rules = json!({"r":{"action":"connection","protected":true,"options":{"enabled":"1"}}});
        let entries = json!([{"id":"r","action":"connection","options":{"enabled":"0"},"after":{"enabled":"0"},"before":{"enabled":null}}]);
        assert_eq!(plan(&rules, &entries, false), Err("protected_rule"));
        assert_eq!(plan(&rules, &entries, true), Err("concurrent_change"));
    }
}
