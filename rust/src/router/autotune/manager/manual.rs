use super::*;
fn recommendation(g: &Value, p: &Value, now: u64) -> Option<String> {
    let r = &g["result"];
    let measured = g["last"].number("at", 0) as u64;
    let why = if r["status"] == "conflict" {
        "conflict"
    } else if r["status"] == "direct_stable" || r["candidate"] == "direct" {
        "direct_not_applicable"
    } else if r["status"] == "not_applicable" {
        return Some(format!("plan_not_applicable:{}", r.s("reason")));
    } else if r["status"] != "recommendation" || r.s("candidate").is_empty() {
        "no_recommendation"
    } else if g["ready"] != true || g["pending"]["candidate"] != r["candidate"] {
        "not_confirmed"
    } else if !decision::confident(r, p, "min_confidence") {
        "confidence_too_low"
    } else if measured == 0
        || now.saturating_sub(measured) > 2 * p.number("interval_seconds", 0) as u64
    {
        "recommendation_stale"
    } else if decision::cooling(g, &r.s("candidate"), now) {
        "candidate_in_cooldown"
    } else {
        return None;
    };
    Some(why.into())
}
fn fresh(current: &Value, g: &Value, s: &Value) -> Option<&'static str> {
    let mut ids = current.list("targets");
    let mut before = g.list("targets");
    ids.sort_unstable();
    before.sort_unstable();
    let r = &current["result"];
    if !current.is_object() {
        Some("owner_changed")
    } else if current["custom"] == true {
        Some("custom_strategy_kept")
    } else if current["fingerprint"] != g["fingerprint"] {
        Some("rule_changed")
    } else if current.s("current") != g.s("current") {
        Some("strategy_changed")
    } else if before != ids {
        Some("targets_changed")
    } else if r["status"] != "recommendation"
        || r["candidate"] != g["result"]["candidate"]
        || r["representative"].is_null()
    {
        Some("recommendation_changed")
    } else if ids.iter().any(|id| {
        let fp = &s["targets"][id]["fingerprint"];
        !fp.is_null() && *fp != current["fingerprint"]
    }) {
        Some("rule_changed")
    } else {
        None
    }
}
impl Manager<'_> {
    pub(super) fn manual(&self, name: &str, job: &str) -> Value {
        if !state::valid(name) {
            return error("invalid_group");
        }
        if !ready() {
            return error("state_dir_unavailable");
        }
        let Some(_lock) = worker_lock() else {
            return json!({"status":"busy","result":"refused","reason":"autotune_worker_running","group":name});
        };
        let started = at();
        let Some(rows) = sections() else {
            return json!({"status":"failed","reason":"config_unavailable","group":name});
        };
        let data = policy::load(&rows);
        let p = &data["policy"];
        let refuse =
            |why: &str| json!({"status":"refused","result":"refused","reason":why,"group":name});
        if p["mode"] != "recommend" {
            return refuse(if p["mode"] == "off" {
                "mode_off"
            } else {
                "mode_not_recommend"
            });
        }
        let state = state::load();
        if !state["recovered_from"].is_null() {
            return refuse("state_recovered");
        }
        if observing(&state) {
            return refuse("observation_in_progress");
        }
        let g = &state["groups"][name];
        if let Some(why) = recommendation(g, p, started) {
            return refuse(&why);
        }
        let candidate = g["result"].s("candidate");
        let Ok(catalog) = catalog::Catalog::load(self.router) else {
            return refuse("candidate_unsupported");
        };
        let checked = catalog
            .find(&candidate)
            .map(|e| catalog.validate(e))
            .unwrap_or_default();
        if checked["state"] != "supported" || checked["protocol"] != "tcp" {
            return refuse("candidate_unsupported");
        }
        if let Some(why) = self.blocker(true) {
            return refuse(&why);
        }
        let extra = json!({"kind":"apply","job":(!job.is_empty()).then_some(job),"phase":"checking","group":name,"candidate":candidate,"phase_at":started});
        let Some((crashed, old)) = self.begin("manual", name, started, p, extra) else {
            return refuse("state_write_failed");
        };
        let previous = if crashed.is_object() { crashed } else { old };
        let finish = |why: &str| {
            recorded(
                refuse(why),
                state::update(|s| s["worker"] = previous.clone()),
            )
        };
        let (measured, _) = lists::expand(&rows, data.items("targets"));
        let computed = groups::compute(&catalog, &rows, &measured, &state, false);
        let current = &computed["groups"][name];
        if let Some(why) = fresh(current, g, &state) {
            return finish(why);
        }
        let r = &current["result"];
        let rep = r.s("representative");
        let Some(t) = measured.iter().find(|t| t["id"] == rep) else {
            return finish("measurement_unavailable");
        };
        let full = state::full(&rep);
        if full["status"] != "selected"
            || full["selected"] != candidate
            || full["target"]["host"] != t["host"]
        {
            return finish("measurement_unavailable");
        }
        let Some(dns) = resolver(t, &rows) else {
            return finish("resolver_missing");
        };
        let record = self.apply_group(name, r, full, &dns, "manual", g);
        let ran = record["outcome"].is_object();
        let status = match record["status"].as_str() {
            Some("applied" | "no_change_required") => "ok",
            _ if ran => "failed",
            _ => "refused",
        };
        let output = json!({"status":status,"result":if ran{record.s("status")}else{"refused".to_owned()},
            "reason":record["reason"],"group":name,"candidate":candidate,"trigger":"manual","finished_at":at()});
        // Publish the result and clear the running marker in a single write.
        recorded(
            output,
            state::update(|s| {
                decision::applied(&mut s["groups"][name], &record, p);
                array(&mut s["applies"]).push(record);
                s["worker"] = previous;
            }),
        )
    }
    pub(super) fn rollback(&self) -> Value {
        if !ready() {
            return error("state_dir_unavailable");
        }
        let Some(_lock) = worker_lock() else {
            return json!({"status":"busy","result":"refused","reason":"autotune_worker_running"});
        };
        let mut r = self.apply(&["rollback"]);
        if r.is_null() {
            r = error("rollback_output_invalid");
        }
        let name = r["mutation"]["section"]
            .as_str()
            .filter(|s| state::valid(s));
        let candidate = r["selected"].as_str().filter(|s| valid_candidate(s));
        let mut saved = true;
        if let (Some("rolled_back" | "needs_attention"), Some(group), Some(id)) =
            (r["status"].as_str(), name, candidate)
        {
            let data = policy::load(&sections().unwrap_or_default());
            let p = &data["policy"];
            saved = state::update(|s| {
                if observing(s) {
                    observation::finish(s, "ended", "operator_rollback", p);
                }
                let g = &mut s["groups"][group];
                if !g.is_object() {
                    *g = decision::empty();
                }
                g["last_apply"] = json!({"at":at(),"group":group,"candidate":id,"representative":null,"status":r["status"],
                    "reason":"operator_rollback","counted":false,"attempted":true,"trigger":"manual"});
                decision::cooldown(g, id, p, at());
                decision::reset(g);
            });
        }
        let status = match r["status"].as_str() {
            Some("rolled_back") => "ok",
            Some("busy") => "busy",
            _ => "failed",
        };
        recorded(
            json!({"status":status,"result":r.opt("status","failed"),"reason":r["reason"],"group":name,"candidate":candidate,
            "restored":status=="ok"&&r["rollback"]["status"]=="success","finished_at":at()}),
            saved,
        )
    }
}
