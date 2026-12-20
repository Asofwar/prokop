//! The flash record is shared with snapshot retention. Distinguish a
//! stopped operation, a candidate in use and a newer user edit on recovery.
use super::*;
use std::os::unix::fs::DirBuilderExt;
pub(super) fn path() -> PathBuf {
    env_or(
        "PROKOP_AUTOTUNE_APPLY_STATE",
        "/etc/prokop/autotune-apply.json",
    )
    .into()
}
pub(super) fn record() -> Value {
    let path = path();
    if !path.exists() {
        return Value::Null;
    }
    let v = bounded_json(path, 2 * 1024 * 1024);
    if v["phase"].is_string() {
        v
    } else {
        json!({"phase":"needs_attention","status":"needs_attention","reason":"apply_state_unreadable","unreadable":true})
    }
}
pub(super) fn save(v: &Value) -> bool {
    let path = path();
    if let Some(dir) = path.parent() {
        if !dir.exists() && fs::DirBuilder::new().mode(0o700).create(dir).is_err() {
            return false;
        }
    }
    if fs::symlink_metadata(&path).is_ok_and(|m| !m.is_file()) {
        return false;
    }
    flush_as(&path, format!("{}\n", json_text(v)).as_bytes(), 0o600, true).is_ok()
}
pub(super) fn finish(v: &mut Value, phase: &str, why: Option<&str>) {
    v["phase"] = phase.into();
    v["status"] = phase.into();
    if let Some(text) = why {
        v["reason"] = text.into();
    }
    v["finished_at"] = at().into();
}
pub(super) fn fingerprint(raw: &str) -> String {
    hash(&snapshots::fingerprint(raw))
}
pub(super) fn current_hash() -> String {
    store::config().map_or_else(String::new, |v| hash(&v))
}
pub(super) fn working() -> Option<(String, String)> {
    let id = store::pointer(store::LKG);
    let mut v = store::snapshot(&id, true)?;
    let Value::String(content) = v["content"].take() else {
        return None;
    };
    Some((id, content))
}
pub(super) fn source(s: &Value, pre: &Value) -> Option<String> {
    if !s.on("unreadable") {
        if let Some(id) = pre
            .as_str()
            .filter(|v| store::valid_id(v) && store::snapshot(v, true).is_some())
        {
            return Some(id.into());
        }
    }
    let (id, content) = working()?;
    (s.on("unreadable")
        || valid_hash(&s.s("plan_config_fingerprint"))
            && s["plan_config_fingerprint"] == fingerprint(&content))
    .then_some(id)
}
fn pre_snapshot(s: &Value) -> Value {
    if !s["pre_snapshot"].is_null() {
        return s["pre_snapshot"].clone();
    }
    if !valid_hash(&s.s("plan_config_hash")) {
        return Value::Null;
    }
    let start = s.number("started_at", 0).saturating_sub(1);
    let mut newest = None;
    for e in fs::read_dir(store::root()).into_iter().flatten().flatten() {
        let Some(name) = e
            .file_name()
            .to_str()
            .and_then(|s| s.strip_suffix(".json"))
            .filter(|s| store::valid_id(s))
            .map(String::from)
        else {
            continue;
        };
        let Some(item) = store::snapshot(&name, false) else {
            continue;
        };
        let at = item.number("created_at", 0);
        if item["reason"] == "before-autotune"
            && item["config_hash"] == s["plan_config_hash"]
            && at >= start
            && newest.as_ref().is_none_or(|(prev, _)| at > *prev)
        {
            newest = Some((at, name));
        }
    }
    newest.map(|(_, id)| id).into()
}
pub(super) fn runs_candidate(s: &Value, sections: &[Value]) -> bool {
    let m = &s["mutation"];
    let (Some(name), Some(to)) = (m["section"].as_str(), m["to"].as_str()) else {
        return false;
    };
    section(sections, name).is_some_and(|row| {
        routing::config::enabled(row)
            && row["options"]["action"] == "zapret"
            && row["options"]["nfqws_opt"]
                .as_str()
                .is_some_and(|v| normalize(v) == normalize(to))
    })
}
pub(super) fn unresolved(s: &Value, d: &Value) -> bool {
    s.on("unreadable")
        || !s["mutation"].is_null()
            && d["diagnosis"] != "superseded"
            && d["diagnosis"] != "not_applied"
            && undecided(s)
}
impl Apply<'_> {
    pub(super) fn recorded_plan(&self, s: &Value, rows: &[Value]) -> (Value, Value) {
        let target = &s["target"];
        let owner = self.owner(rows, &target.s("host"), &target.s("ip"), true);
        let p = json!({"target":target,"owner":{"section":s["mutation"]["section"],"queue":owner["queue"],
            "outbound":owner["outbound"],"mark_value":owner["mark_value"]},"changes":[s["mutation"]],"config_hash":s["plan_config_hash"]});
        (p, owner)
    }
    pub(super) fn diagnosis(&self, s: &Value) -> Value {
        let raw = store::config();
        let hash = raw.as_deref().map(hash).unwrap_or_default();
        let fp = raw.as_deref().map(fingerprint).unwrap_or_default();
        let matches = |key: &str, name: &str| s[key] == hash || !fp.is_empty() && s[name] == fp;
        let config = if !valid_hash(&hash) {
            "unreadable"
        } else if matches("plan_config_hash", "plan_config_fingerprint") {
            "pre_apply"
        } else if matches("candidate_hash", "candidate_fingerprint") {
            "candidate"
        } else {
            "other"
        };
        let guards = self.guards();
        let state = if s.on("unreadable") {
            "state_unreadable"
        } else if !guards.is_empty() || snapshots::busy(self.router) {
            "in_transaction"
        } else {
            match config {
                "pre_apply" => "not_applied",
                "candidate" => "candidate_active",
                "other" => "superseded",
                _ => "in_transaction",
            }
        };
        let mut v = json!({"diagnosis":state,"config_is":config,"config_hash":hash,"guards":guards,"pre_snapshot":pre_snapshot(s)});
        if state == "superseded" && s["phase"] == "applied" && s["applied"] == true {
            let rows = routing::config::parse(raw.as_deref().unwrap_or_default());
            let candidate = s["target"].is_object() && runs_candidate(s, &rows) && {
                let (_, o) = self.recorded_plan(s, &rows);
                o.on("decided") && o["kind"] == "zapret" && o["section"] == s["mutation"]["section"]
            };
            v["candidate_in_effect"] = candidate.into();
        }
        v
    }
    pub(super) fn status(&self) -> Value {
        let s = record();
        let d = if s.is_object() {
            self.diagnosis(&s)
        } else {
            json!({"config_hash":current_hash(),"guards":self.guards()})
        };
        let held = guard::held(self.router);
        let mut v = json!({"state":s,"config_hash":d["config_hash"],"guards":d["guards"],"runtime_guard":self.runtime_guard(),
             "snapshot_operation":snapshots::busy(self.router),"service_action":self.service_action(),"service_stopped":self.stopped(),"autotune_lock_held":held});
        if s.is_object() {
            for k in ["config_is", "pre_snapshot", "diagnosis"] {
                v[k] = d[k].clone();
            }
            v["pre_snapshot_present"] = d["pre_snapshot"]
                .as_str()
                .is_some_and(|id| store::valid_id(id) && store::file(id).exists())
                .into();
            v["rollback_source_present"] = source(&s, &d["pre_snapshot"]).is_some().into();
            v["resolved"] = ((finished(&s.s("phase")) || !held) && !unresolved(&s, &d)).into();
            v["candidate_in_effect"] = d.on("candidate_in_effect").into();
            v["unverified_strategy"] = (d["diagnosis"] == "superseded"
                && s["applied"] != true
                && undecided(&s)
                && runs_candidate(&s, &current_config()))
            .into();
        }
        v
    }
}
