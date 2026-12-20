use super::*;
fn latest(s: &Value, t: &Value) -> Value {
    let id = t.s("id");
    let key = watch::identity(t);
    s["groups"]
        .as_object()
        .into_iter()
        .flat_map(|g| g.values())
        .map(|g| &g["watch"][&id])
        .filter(|v| v["key"] == key)
        .max_by_key(|v| v.number("at", 0))
        .cloned()
        .unwrap_or_default()
}
impl Manager<'_> {
    pub(super) fn apply_summary(&self) -> Value {
        if !apply_file().exists() {
            return Value::Null;
        }
        let st = self.apply(&["status"]);
        let s = &st["state"];
        if !s.is_object() {
            return json!({"phase":null,"reason":"apply_status_unavailable","group":null,"candidate":null,"finished_at":null,
                "resolved":null,"diagnosis":null,"in_progress":false,"rollback":false,"unverified_strategy":false});
        }
        let open = applying(s);
        let in_progress = open && st["autotune_lock_held"] == true;
        let active = st["diagnosis"] == "candidate_active"
            && (open
                || matches!(s["phase"].as_str(), Some("applied" | "needs_attention"))
                || s["phase"] == "failed" && s["reason"] == "interrupted_after_apply")
            || st["diagnosis"] == "superseded"
                && st["candidate_in_effect"] == true
                && s["phase"] == "applied";
        json!({"phase":s["phase"].as_str(),"reason":s["reason"].as_str(),"group":s["mutation"]["section"].as_str().filter(|s|state::valid(s)),
          "candidate":s["selected"].as_str().filter(|s|valid_candidate(s)),"finished_at":s["finished_at"].as_i64(),"resolved":st["resolved"]==true,
          "diagnosis":st["diagnosis"].as_str(),"in_progress":in_progress,"rollback":!in_progress&&st["rollback_source_present"]==true&&(s["unreadable"]==true||active),
          "unverified_strategy":st["unverified_strategy"]==true})
    }
    pub(super) fn status(&self) -> Value {
        let Some(rows) = sections() else {
            return error("config_unavailable");
        };
        let data = policy::load(&rows);
        let mut state = state::delayed(state::load());
        let (expanded, lists) = lists::expand(&rows, data.items("targets"));
        let mut targets = vec![];
        for mut t in data.items("targets").iter().cloned() {
            if !t["watch_min_bps"].is_null() {
                t["watch"] = latest(&state, &t);
            }
            t["last"] = if t["rule_set"].is_null() {
                groups::last(&state, &t).clone()
            } else {
                Value::Null
            };
            t["list"] = lists[t.s("id")].clone();
            targets.push(t);
        }
        for mut t in expanded.into_iter().filter(|t| !t["parent"].is_null()) {
            t["last"] = groups::last(&state, &t).clone();
            targets.push(t);
        }
        let worker = state::worker(state["worker"].take());
        json!({"status":"ok","policy":data["policy"],"errors":data["errors"],"targets":targets,
            "lists":lists::visible(&rows,&singbox(&rows)),"groups":state["groups"],"next_run_at":state["next_run_at"],"worker":worker,
            "recovered_at":state["recovered_at"],"state_recovered":state["recovered_from"],"observation":state["observation"],
            "apply":self.apply_summary(),"clock":diagnostics::clock::status()})
    }
    pub(super) fn target(&self, id: &str) -> Value {
        if !state::valid(id) {
            return error("invalid_target");
        }
        let Some(rows) = sections() else {
            return error("config_unavailable");
        };
        let (expanded, _) = lists::expand(&rows, policy::load(&rows).items("targets"));
        let Some(t) = expanded
            .iter()
            .find(|t| t["id"] == id && t["list_error"].is_null())
        else {
            return error("unknown_target");
        };
        let state = state::load();
        let last = groups::last(&state, t);
        json!({"status":"ok","target":t,"last":last,"full":last.is_object().then(||state::full(id))})
    }
    pub(super) fn groups(&self) -> Result<Value> {
        let Some(rows) = sections() else {
            return Ok(error("config_unavailable"));
        };
        let (targets, _) = lists::expand(&rows, policy::load(&rows).items("targets"));
        let mut v = groups::compute(
            &catalog::Catalog::load(self.router)?,
            &rows,
            &targets,
            &state::load(),
            true,
        );
        v["status"] = "ok".into();
        Ok(v)
    }
}
