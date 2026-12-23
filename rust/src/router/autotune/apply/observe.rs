use super::*;
const PATH_CHECKS: [&str; 7] = [
    "traffic_sing_box_path",
    "traffic_dpi_queue",
    "traffic_rule_path",
    "traffic_rule_mark",
    "verify_path_available",
    "verify_path_created",
    "verify_path_removed",
];
fn unsure(reason: &str) -> Value {
    result("inconclusive", reason)
}
fn ended(reason: &str) -> Value {
    result("ended", reason)
}
impl Apply<'_> {
    pub(super) fn observe(&self, started: u64, confirm: bool) -> Value {
        let mut s = record();
        if !id_matches(&s, started) {
            return ended("record_changed");
        }
        if clock_bad() {
            return unsure("clock_unsynced");
        }
        if s["phase"] != "applied" {
            let mut r = ended(&format!("apply_{}", s.s("phase")));
            if !confirm {
                r["phase"] = s["phase"].clone();
                r["apply_reason"] = s["reason"].clone();
            }
            return r;
        }
        if confirm {
            if s["lkg"] == "confirmed" {
                return result("confirmed", "already_confirmed");
            }
            if s["lkg"] != PENDING {
                return ended("not_observed");
            }
        }
        let d = self.diagnosis(&s);
        let edited = edited(&d);
        match d.s("diagnosis").as_str() {
            "superseded" if !edited => return ended("config_changed"),
            "not_applied" => return ended("not_applied"),
            "candidate_active" | "superseded" => {}
            other => return unsure(other),
        }
        if self.stopped() {
            return unsure("service_stopped");
        }
        if self.runtime_guard() {
            return unsure("runtime_guard_active");
        }
        if let Some(why) = self.service_action() {
            return unsure(why);
        }
        if confirm {
            let confirmed = self.snapshots(&["confirm-working", "autotune", &s.s("pre_snapshot")]);
            if confirmed["status"] != "confirmed" {
                return unsure(&format!("lkg_{}", reason(&confirmed)));
            }
            s["lkg"] = "confirmed".into();
            s["lkg_confirmed_at"] = at().into();
            if edited {
                s["lkg_config_edited"] = true.into();
            }
            if !save(&s) {
                return unsure("state_write_failed");
            }
            return json!({"status":"confirmed","reason":null});
        }
        if table_state(TABLE) != "absent" {
            return unsure("probe_path_present");
        }
        let (p, owner) = self.recorded_plan(&s, &current_config());
        if !owner.on("decided")
            || owner["kind"] != "zapret"
            || owner["section"] != s["mutation"]["section"]
        {
            return unsure("rule_owner_changed");
        }
        let mut v = self.verify(&p, &s["mutation"].s("to"), true);
        if v.on("interrupted") || self.interrupt.stopped() {
            return result("interrupted", "interrupted");
        }
        let failing = failures(&v);
        let ok = v.on("ok");
        let t = &mut v["traffic"];
        let probes = t.items("probes");
        let mut output = json!({"status":"inconclusive","reason":null,"failing":failing,"at":at(),
            "successes":probes.iter().filter(|p|p["class"]=="success").count(),"attempted":probes.len(),
            "classes":probes.iter().map(|p|&p["class"]).collect::<Vec<_>>(),"control":null});
        if edited {
            output["config_edited"] = true.into();
        }
        if ok {
            output["status"] = "ok".into();
            return output;
        }
        let reason = if !t.is_object() {
            "runtime_not_coherent"
        } else if t.on("network_unavailable") {
            "network_unavailable"
        } else if traffic_clock(t) {
            "clock_problem"
        } else if failing == ["application_transfer"] {
            if t["application"] == "failure" {
                output["status"] = "failed".into();
                "application_failed"
            } else {
                "application_unverified"
            }
        } else if failing == ["traffic_transport"] {
            if !self.settle(&p, t) || self.interrupt.stopped() {
                return result("interrupted", "interrupted");
            }
            output["control"] = t["control"]["verdict"].clone();
            if t.on("network_unavailable") {
                "network_unavailable"
            } else {
                output["status"] = "failed".into();
                "traffic_failed"
            }
        } else if failing.iter().any(|n| PATH_CHECKS.contains(&n.as_str())) {
            "path_unproven"
        } else {
            "runtime_not_coherent"
        };
        output["reason"] = reason.into();
        output
    }
}
