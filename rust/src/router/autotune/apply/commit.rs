use super::*;
use record::{current_hash, unresolved};
fn refusal(mut audit: Value, mut previous: Value, state: &str, why: &str) -> Value {
    finish(&mut audit, state, Some(why));
    if !previous["reload"].is_null() {
        previous["last_attempt"] = json!({"status":state,"reason":why,"selected":audit["selected"],"started_at":audit["started_at"],"finished_at":audit["finished_at"]});
        save(&previous);
    } else {
        save(&audit);
    }
    audit
}
fn final_record(mut audit: Value, state: &str, why: Option<&str>) -> Value {
    finish(&mut audit, state, why);
    if !save(&audit) {
        audit["state_write_failed"] = true.into();
        if state == "applied" {
            finish(&mut audit, "needs_attention", Some("state_write_failed"));
        }
    }
    audit
}
impl Apply<'_> {
    fn stale(&self, p: &Value, resolver: &str) -> std::result::Result<String, &'static str> {
        if self.stopped() {
            return Err("service_stopped");
        }
        if self.runtime_guard() {
            return Err("runtime_guard_active");
        }
        if !self.guards().is_empty() {
            return Err("restore_guard_active");
        }
        if snapshots::busy(self.router) {
            return Err("snapshot_operation_in_progress");
        }
        if let Some(why) = self.service_action() {
            return Err(why);
        }
        if table_state(TABLE) != "absent" {
            return Err("probe_path_present");
        }
        if !self.remove_verify() {
            return Err("verify_path_present");
        }
        if uncommitted() {
            return Err("uncommitted_uci_changes");
        }
        let raw = store::config().ok_or("config_changed")?;
        if p["config_hash"] != hash(&raw) {
            return Err("config_changed");
        }
        let fp = fingerprint(&raw);
        if !valid_hash(&fp)
            || !record::working().is_some_and(|(_, content)| fp == fingerprint(&content))
        {
            return Err("config_not_last_known_good");
        }
        let sections = routing::config::parse(&raw);
        let owner = &p["owner"];
        let change = &p["changes"][0];
        let Some(rule) = section(&sections, &owner.s("section")) else {
            return Err("strategy_changed");
        };
        if change["from"] != normalize(&rule["options"].s("nfqws_opt")) {
            return Err("strategy_changed");
        }
        let target = &p["target"];
        let host = target.s("host");
        if !probe::production_dns(&host).on("fakeip") {
            return Err("target_not_fakeip_routed");
        }
        let actual = self.owner(&sections, &host, &target.s("ip"), true);
        if !actual.on("decided")
            || actual["kind"] != "zapret"
            || actual["section"] != owner["section"]
            || actual["queue"] != owner["queue"]
        {
            return Err("rule_owner_changed");
        }
        if !self.verify(p, &change.s("from"), false).on("ok") {
            return Err("runtime_not_on_planned_strategy");
        }
        let dns = target.s("resolver");
        let resolved = probe::resolve(&host, if resolver.is_empty() { &dns } else { resolver });
        if resolved["status"] != "ok" || !resolved.items("addresses").contains(&target["ip"]) {
            return Err("target_resolution_changed");
        }
        let e = self
            .catalog
            .find(&p.s("selected"))
            .ok_or("candidate_invalid")?;
        let checked = self.catalog.validate(e);
        let splice = strategy::splice(&self.effective(&change.s("from")), &checked.s("nfqws_opt"));
        if checked["state"] != "supported"
            || checked["protocol"] != "tcp"
            || checked["provider"] != "zapret"
            || !splice["error"].is_null()
            || splice["opt"] != change["to"]
        {
            return Err("candidate_invalid");
        }
        Ok(raw)
    }
    pub(super) fn commit(&self, p: &Value, resolver: &str, observed: bool) -> Value {
        if !validate_plan(p) {
            return json!({"status":"failed","reason":"invalid_plan","applied":false});
        }
        let previous = record();
        if previous.is_object() {
            let d = self.diagnosis(&previous);
            if unresolved(&previous, &d) {
                return json!({"status":"failed","reason":"previous_apply_unresolved","previous_phase":previous["phase"],"diagnosis":d["diagnosis"],"applied":false});
            }
        }
        let change = &p["changes"][0];
        let mut audit = json!({"target":p["target"],"selected":p["selected"],"selection":p["selection"],"plan_config_hash":p["config_hash"],
            "candidate_hash":p["candidate_hash"],"mutation":change,"scope":p["scope"],"started_at":at(),"pre_snapshot":null,"reload":null,
            "verification":null,"rollback":null,"phase":"checking","applied":false});
        let raw = self.stale(p, resolver);
        let aborted = |v, old| refusal(v, old, "failed", "interrupted_before_mutation");
        if self.interrupt.stopped() {
            return aborted(audit, previous);
        }
        let raw = match raw {
            Ok(s) => s,
            Err(why) => return refusal(audit, previous, "stale", why),
        };
        if clock_bad() {
            return refusal(audit, previous, "stale", "clock_unsynced");
        }
        let candidate = plan::build(&raw, &p["owner"].s("section"), &change.s("to"));
        if self.interrupt.stopped() {
            return aborted(audit, previous);
        }
        let candidate = match candidate {
            Ok(c) if c.hash == p["candidate_hash"] => c,
            Ok(_) => return refusal(audit, previous, "stale", "candidate_differs_from_plan"),
            Err(why) => return refusal(audit, previous, "stale", why),
        };
        audit["plan_config_fingerprint"] = fingerprint(&raw).into();
        let fp = fingerprint(&candidate.content);
        if !valid_hash(&fp) || !valid_hash(&audit.s("plan_config_fingerprint")) {
            return refusal(audit, previous, "failed", "hash_unavailable");
        }
        audit["candidate_fingerprint"] = fp.clone().into();
        if self.interrupt.stopped() {
            return aborted(audit, previous);
        }
        let Some(file) = plan::temporary("candidate", &candidate.content) else {
            return refusal(audit, previous, "failed", "candidate_write_failed");
        };
        drop((candidate, raw));
        audit["phase"] = "applying".into();
        if !save(&audit) {
            return refusal(audit, previous, "failed", "state_write_failed");
        }
        if self.interrupt.stopped() {
            return aborted(audit, previous);
        }
        let keep = if !previous["reload"].is_null() {
            previous.s("pre_snapshot")
        } else {
            String::new()
        };
        let applied = self.snapshots(&["apply", &file.0, &p.s("config_hash"), &keep]);
        drop(file);
        audit["reload"] = summary(&applied);
        audit["pre_snapshot"] = applied["pre_snapshot"].clone();
        let state = applied.s("status");
        let why = applied.s("reason");
        match state.as_str() {
            "stale" | "no_change" => {
                audit["reload"] = Value::Null;
                return if state == "stale" {
                    refusal(
                        audit,
                        previous,
                        "stale",
                        &applied.opt("reason", "config_changed"),
                    )
                } else {
                    refusal(
                        audit,
                        previous,
                        "no_change_required",
                        "candidate_already_active",
                    )
                };
            }
            "needs_attention" => {
                return final_record(audit, "needs_attention", Some(&format!("apply_{why}")))
            }
            "success" => {}
            _ => {
                let hash = current_hash();
                let restored = valid_hash(&hash) && p["config_hash"] == hash;
                let guards = self.guards();
                if state != "recovered"
                    && !applied.on("started")
                    && valid_hash(&hash)
                    && guards.is_empty()
                    && (restored || why == "concurrent_change")
                {
                    audit["reload"] = Value::Null;
                    return if why == "concurrent_change" {
                        refusal(audit, previous, "stale", "config_changed")
                    } else {
                        refusal(
                            audit,
                            previous,
                            "failed",
                            &format!("apply_failed:{}", reason(&applied)),
                        )
                    };
                }
                let message = if state != "recovered" {
                    format!("apply_failed:{why}")
                } else if why == "target_reload_queued" {
                    "reload_queued_recovered".into()
                } else {
                    "reload_failed_recovered".into()
                };
                let status = if restored && guards.is_empty() && !snapshots::busy(self.router) {
                    "failed"
                } else {
                    "needs_attention"
                };
                audit["config_restored"] = restored.into();
                audit["guards"] = json!(guards);
                return final_record(audit, status, Some(&message));
            }
        }
        audit["phase"] = "verifying".into();
        save(&audit);
        audit["verification"] = self.verify(p, &change.s("to"), true);
        let v = &audit["verification"];
        if v.on("interrupted") || self.interrupt.stopped() {
            audit["rollback_available"] = true.into();
            return final_record(audit, "failed", Some("interrupted_after_apply"));
        }
        if !v.on("ok") {
            let t = &v["traffic"];
            let why = if t.on("network_unavailable") {
                "verification_network_unavailable"
            } else if traffic_clock(t) {
                "verification_clock_problem"
            } else if t["application"] == "unknown" && failures(v).len() == 1 {
                "application_unverified"
            } else {
                "verification_failed"
            };
            let mut out = self.rollback_to(audit, p, why);
            if why == "verification_failed"
                && out["phase"] == "rolled_back"
                && !self.interrupt.stopped()
            {
                let t = &mut out["verification"]["traffic"];
                if self.settle(p, t) && t.on("network_unavailable") {
                    out["reason"] = "verification_network_unavailable".into();
                }
                save(&out);
            }
            return out;
        }
        audit["applied"] = true.into();
        if !store::config().is_some_and(|raw| fingerprint(&raw) == fp) {
            audit["lkg"] = "not_confirmed".into();
            return final_record(
                audit,
                "needs_attention",
                Some("config_changed_during_verification"),
            );
        }
        if observed {
            audit["lkg"] = PENDING.into();
        } else {
            let confirmed =
                self.snapshots(&["confirm-working", "autotune", &audit.s("pre_snapshot")]);
            audit["lkg"] = confirmed["status"].clone();
            if confirmed["status"] != "confirmed" {
                return final_record(audit, "needs_attention", Some("lkg_confirm_failed"));
            }
        }
        final_record(audit, "applied", None)
    }
}
