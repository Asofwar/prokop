//! The pre-apply snapshot is usable only while the file still belongs to
//! this transaction. With later edits, revert the strategy on a fresh copy
//! and submit that copy against the hash of the edited configuration.
use super::*;
use record::{current_hash, source};
const MANUAL: &str = "operator_rollback";
const OBSERVED: &str = "observation_failed";
impl Apply<'_> {
    fn event(&self, r: &Value, phase: &str, why: &str, candidate: &str) {
        if !r.on("started") {
            return;
        }
        let status = if phase == "rolled_back" {
            "success"
        } else if r["status"] == "restored_not_started" {
            "not_started"
        } else {
            "failure"
        };
        let trigger = if why == MANUAL { "manual" } else { "automatic" };
        silent(&mut self.router.module(
            "diagnostics/health",
            &["record", "autotune_rollback", status, trigger, candidate],
        ));
    }
    fn restore(&self, args: &[&str], why: &str, waiting: &str) -> Value {
        let mut r = self.snapshots(args);
        for _ in 0..number_env("PROKOP_AUTOTUNE_ROLLBACK_WAIT_SECONDS", 300) {
            if why == MANUAL
                || r["status"] != waiting
                || r["reason"] != "service_action_in_progress"
                || self.interrupt.stopped()
            {
                break;
            }
            pause();
            if self.service_action().is_none() {
                r = self.snapshots(args);
            }
        }
        r
    }
    fn not_started(&self, mut s: Value, original: Value, r: &Value, why: &str) -> Value {
        s["phase"] = original;
        let reason = reason(r);
        s["last_attempt"] =
            json!({"status":"failed","reason":format!("rollback_{reason}"),"finished_at":at()});
        save(&s);
        self.event(r, "failed", why, &s.s("selected"));
        failure(&s["phase"], &format!("rollback_not_started:{reason}"))
    }
    fn end_rollback(
        &self,
        mut s: Value,
        r: &Value,
        why: &str,
        ok: bool,
        detail: Option<String>,
    ) -> Value {
        let phase = if ok { "rolled_back" } else { "needs_attention" };
        let message = detail.unwrap_or_else(|| {
            if !ok && self.interrupt.stopped() {
                format!("{why}:proof_interrupted")
            } else {
                why.into()
            }
        });
        finish(&mut s, phase, Some(&message));
        if !save(&s) {
            s["state_write_failed"] = true.into();
        }
        self.event(r, phase, why, &s.s("selected"));
        s
    }
    pub(super) fn rollback_to(&self, mut s: Value, p: &Value, why: &str) -> Value {
        let original = s["phase"].take();
        s["phase"] = "rolling_back".into();
        save(&s);
        let fp = s.s("candidate_fingerprint");
        let expected = if valid_hash(&fp) {
            fp
        } else {
            s.s("candidate_hash")
        };
        let r = self.restore(
            &["restore", &s.s("pre_snapshot"), &expected, "autotune"],
            why,
            "busy",
        );
        s["rollback"] = summary(&r);
        let changed = r["reason"] == "config_changed_during_transaction";
        if changed {
            s["rollback"]["saved_snapshot"] = r["saved_snapshot"].clone();
        }
        if r["status"] != "success" {
            if matches!(why, MANUAL | OBSERVED)
                && self.guards().is_empty()
                && ((changed && !r.on("started"))
                    || self.diagnosis(&s)["diagnosis"] == "candidate_active")
            {
                return self.not_started(s, original, &r, why);
            }
            let cause = if !changed {
                format!("rollback_{}", r.s("status"))
            } else if r.on("started") {
                "config_changed_during_rollback".into()
            } else {
                "config_changed_during_transaction".into()
            };
            return self.end_rollback(s, &r, why, false, Some(format!("{why}:{cause}")));
        }
        let raw = store::config();
        let hash = raw.as_deref().map(hash).unwrap_or_default();
        let lkg = store::pointer(store::LKG);
        let old = self.verify(p, &p["changes"][0].s("from"), false);
        let exact = valid_hash(&hash) && p["config_hash"] == hash;
        let restored = exact
            || valid_hash(&s.s("plan_config_fingerprint"))
                && raw
                    .as_deref()
                    .is_some_and(|text| s["plan_config_fingerprint"] == fingerprint(text));
        let pre = s["pre_snapshot"] == lkg;
        let ok = restored && pre && old.on("ok");
        s["rollback"]["config_exact"] = exact.into();
        s["rollback"]["config_hash_restored"] = restored.into();
        s["rollback"]["lkg"] = lkg.into();
        s["rollback"]["lkg_is_pre_snapshot"] = pre.into();
        s["rollback"]["runtime"] = old;
        self.end_rollback(s, &r, why, ok, None)
    }
    fn unreadable(&self) -> Value {
        if self.runtime_guard() {
            return error("runtime_guard_active");
        }
        if !self.guards().is_empty() {
            return error("restore_guard_active");
        }
        if snapshots::busy(self.router) {
            return error("snapshot_operation_in_progress");
        }
        if self.stopped() {
            return error("service_stopped");
        }
        if let Some(why) = self.service_action() {
            return error(why);
        }
        let Some((id, working)) = record::working() else {
            return error("last_known_working_missing");
        };
        let mut v = json!({"phase":"rolled_back","status":"rolled_back","reason":"apply_state_unreadable","mutation":null,
            "rollback":{"status":"not_needed","reason":null,"guard":null,"lkg":id},"started_at":at(),"finished_at":null});
        if !store::config().is_some_and(|current| {
            snapshots::fingerprint(&current) == snapshots::fingerprint(&working)
        }) {
            let r = self.snapshots(&["restore", &id, "", "autotune"]);
            v["rollback"] = summary(&r);
            v["rollback"]["lkg"] = id.into();
            self.event(
                &r,
                if r["status"] == "success" {
                    "rolled_back"
                } else {
                    "failed"
                },
                MANUAL,
                "",
            );
            if r["status"] != "success" {
                return json!({"status":"failed","reason":format!("rollback_{}",reason(&r)),"rollback":v["rollback"]});
            }
        }
        v["finished_at"] = at().into();
        let path = record::path();
        if let Ok(data) = fs::read(&path) {
            let mut backup = path.into_os_string();
            backup.push(".corrupt");
            let _ = replace(Path::new(&backup), &data, 0o600);
        }
        if save(&v) {
            v
        } else {
            json!({"status":"failed","reason":"state_write_failed","rollback":v["rollback"]})
        }
    }
    fn rollback_rule(&self, mut s: Value, why: &str) -> Value {
        let phase = &s["phase"];
        let Some(raw) = store::config() else {
            return failure(phase, "config_unavailable");
        };
        let hash = hash(&raw);
        if !valid_hash(&hash) {
            return failure(phase, "config_unavailable");
        }
        if !self.guards().is_empty() {
            return failure(phase, "restore_guard_active");
        }
        if uncommitted() {
            return failure(phase, "uncommitted_uci_changes");
        }
        // A second editor may have replaced the strategy since diagnosis.
        let rows = routing::config::parse(&raw);
        let (_, owner) = self.recorded_plan(&s, &rows);
        if !record::runs_candidate(&s, &rows)
            || owner["kind"] != "zapret"
            || owner["section"] != s["mutation"]["section"]
        {
            return failure(phase, "rollback_needs_candidate_config");
        }
        let revert = match plan::build(&raw, &s["mutation"].s("section"), &s["mutation"].s("from"))
        {
            Ok(c) => c,
            Err(e) => return failure(phase, &format!("rollback_not_started:{e}")),
        };
        let Some(file) = plan::temporary("candidate", &revert.content) else {
            return failure(phase, "rollback_not_started:candidate_write_failed");
        };
        let original = s["phase"].take();
        s["phase"] = "rolling_back".into();
        save(&s);
        let keep = s.s("pre_snapshot");
        let r = self.restore(&["apply", &file.0, &hash, &keep], why, "stale");
        drop(file);
        s["rollback"] = summary(&r);
        s["rollback"]["mode"] = "rule".into();
        s["rollback"]["edit_snapshot"] = r["pre_snapshot"].clone();
        let now = current_hash();
        if r["status"] != "success" {
            if self.guards().is_empty() && now == hash {
                return self.not_started(s, original, &r, why);
            }
            return self.end_rollback(
                s,
                &r,
                why,
                false,
                Some(format!("{why}:rollback_{}", r.s("status"))),
            );
        }
        let (p, _) = self.recorded_plan(&s, &current_config());
        let old = self.verify(&p, &s["mutation"].s("from"), false);
        let exact = valid_hash(&now) && now == revert.hash;
        let confirmed = if exact && old.on("ok") && !self.interrupt.stopped() {
            self.snapshots(&["confirm-working", "autotune", &keep])
                .s("status")
        } else {
            "not_confirmed".into()
        };
        let ok = confirmed == "confirmed";
        s["rollback"]["config_exact"] = exact.into();
        s["rollback"]["config_hash_restored"] = exact.into();
        s["rollback"]["runtime"] = old;
        s["rollback"]["lkg"] = confirmed.into();
        self.end_rollback(s, &r, why, ok, None)
    }
    pub(super) fn rollback(&self, observed: Option<u64>) -> Value {
        let mut s = record();
        if let Some(id) = observed {
            if !id_matches(&s, id) {
                return error("observed_apply_changed");
            }
            if s["phase"] != "applied" {
                return failure(&s["phase"], "nothing_to_roll_back");
            }
        }
        if s.on("unreadable") {
            return self.unreadable();
        }
        if !s["mutation"].is_object() {
            return error("no_recorded_apply");
        }
        if finished(&s.s("phase"))
            && !matches!(s["phase"].as_str(), Some("applied" | "needs_attention"))
            && !(s["phase"] == "failed" && s["reason"] == "interrupted_after_apply")
        {
            return failure(&s["phase"], "nothing_to_roll_back");
        }
        let d = self.diagnosis(&s);
        if self.runtime_guard() {
            return failure(&s["phase"], "runtime_guard_active");
        }
        if d["diagnosis"] != "candidate_active" && !edited(&d) {
            return json!({"status":"failed","reason":"rollback_needs_candidate_config","diagnosis":d["diagnosis"]});
        }
        if self.stopped() {
            return error("service_stopped");
        }
        if let Some(why) = self.service_action() {
            return error(why);
        }
        remove(&mut s, "last_attempt");
        let why = if observed.is_some() { OBSERVED } else { MANUAL };
        if edited(&d) {
            return self.rollback_rule(s, why);
        }
        let Some(pre) = source(&s, &d["pre_snapshot"]) else {
            return failure(&s["phase"], "pre_apply_snapshot_missing");
        };
        s["pre_snapshot"] = pre.into();
        let (p, _) = self.recorded_plan(&s, &current_config());
        self.rollback_to(s, &p, why)
    }
}
