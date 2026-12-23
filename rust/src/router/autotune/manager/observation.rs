//! Once the policy changes, a late probe must not finish a different run.
//! Match the apply identifier on every write and again in the apply worker.
use super::*;
const PERIOD: u64 = policy::STEP - 60;
const MAX_AGE: u64 = 86400;
const KEEP: usize = 12;

pub(super) fn start(name: &str, applied: &Value, p: &Value, now: u64) -> Value {
    if !applied["apply_started_at"].is_i64() {
        return Value::Null;
    }
    json!({"status":"observing","group":name,"candidate":applied["candidate"],"apply_started_at":applied["apply_started_at"],
        "started_at":now,"checks_required":p["observation_checks"],"passed":0,"failures_in_row":0,"failed":0,"conclusive":0,
        "checks":[],"next_check_at":now+PERIOD,"deadline":now+MAX_AGE})
}

pub(super) fn finish(s: &mut Value, status: &str, why: &str, p: &Value) {
    let o = s["observation"].take();
    let g = &mut s["groups"][o.s("group")];
    if !g.is_object() {
        return;
    }
    let now = at();
    let summary = json!({"status":status,"reason":(!why.is_empty()).then_some(why),"passed":o.number("passed",0),
        "checks_required":o.number("checks_required",0),"failures_in_row":o.number("failures_in_row",0),"failed":o.number("failed",0),
        "conclusive":o.number("conclusive",0),"started_at":o["started_at"],"finished_at":now});
    if matches!(status, "rolled_back" | "needs_attention") {
        if !g["last_apply"].is_object() {
            g["last_apply"] = json!({"group":o["group"],"candidate":o["candidate"]});
        }
        update(
            &mut g["last_apply"],
            json!({"status":status,"reason":"observation_failed","observation":summary,"rolled_back_at":now}),
        );
        decision::cooldown(g, &o.s("candidate"), p, now);
        decision::reset(g);
    } else if g["last_apply"]["apply_started_at"] == o["apply_started_at"] {
        g["last_apply"]["observation"] = summary;
    }
}
pub(super) fn end(why: &str) {
    if !observing(&state::load()) {
        return;
    }
    let data = policy::load(&sections().unwrap_or_default());
    state::update(|s| {
        if observing(s) {
            finish(s, "ended", why, &data["policy"]);
        }
    });
}
fn change(o: &Value, f: impl FnOnce(&mut Value)) -> bool {
    let mut matched = false;
    state::update(|s| {
        if observing(s) && s["observation"]["apply_started_at"] == o["apply_started_at"] {
            matched = true;
            f(s);
        }
    }) && matched
}
fn skipped(why: &str) -> Value {
    json!({"result":"skipped","reason":why})
}
fn close(o: &Value, p: &Value, status: &str, why: &str) -> Value {
    let recorded = change(o, |s| finish(s, status, why, p));
    json!({"result":status,"reason":(!why.is_empty()).then_some(why),"recorded":recorded,"group":o["group"],"candidate":o["candidate"]})
}
fn pending(o: &Value, key: &str, prefix: &str, why: String) -> Value {
    change(o, |s| {
        s["observation"][key] = json!({"at":at(),"reason":why})
    });
    json!({"result":"observing","reason":format!("{prefix}:{why}"),"group":o["group"],"candidate":o["candidate"]})
}
fn check_entry(o: &mut Value, check: &Value, verdict: &str, now: u64) -> Option<&'static str> {
    let entry = json!({"at":now,"result":verdict,"reason":check["reason"],"successes":check["successes"].as_i64(),"attempted":check["attempted"].as_i64()});
    array(&mut o["checks"]).push(entry);
    state::keep(&mut o["checks"], KEEP);
    o["last_check_at"] = now.into();
    o["next_check_at"] = (now + PERIOD).into();
    let inc = |o: &mut Value, k: &str| o[k] = o.number(k, 0).saturating_add(1).into();
    match verdict {
        "ok" => {
            inc(o, "passed");
            o["failures_in_row"] = 0.into();
        }
        "failed" => {
            inc(o, "failures_in_row");
            inc(o, "failed");
        }
        _ => {}
    }
    if verdict != "inconclusive" {
        inc(o, "conclusive");
    }
    // An isolated failure is tolerated. Two consecutive failures or more
    // than 20% failed conclusive checks cause a rollback after two failures.
    let failing = o.number("failed", 0).saturating_mul(5) > o.number("conclusive", 0);
    if o.number("failures_in_row", 0) >= 2 || failing && o.number("failed", 0) >= 2 {
        Some("rollback")
    } else if o.number("passed", 0) >= o.number("checks_required", 0) && !failing {
        o["verdict"] = "passed".into();
        Some("passed")
    } else {
        None
    }
}
impl Manager<'_> {
    fn confirm(&self, o: &Value, p: &Value) -> Value {
        let c = self.apply(&["confirm", &o.s("apply_started_at")]);
        match c["status"].as_str() {
            Some("confirmed") => {
                let r = close(o, p, "passed", "");
                if r.on("recorded") {
                    self.history(
                        "autotune_observation",
                        "success",
                        "automatic",
                        &o.s("candidate"),
                    );
                }
                r
            }
            Some("ended") => close(o, p, "ended", &c.s("reason")),
            _ => pending(
                o,
                "lkg_attempt",
                "lkg_not_confirmed",
                if c.is_null() {
                    "confirm_output_invalid".into()
                } else {
                    check_reason(&c)
                },
            ),
        }
    }
    fn rollback_observation(&self, o: &Value, p: &Value) -> Value {
        let r = self.apply(&["rollback", "observation", &o.s("apply_started_at")]);
        if matches!(
            r["status"].as_str(),
            Some("rolled_back" | "needs_attention")
        ) {
            return close(o, p, &r.s("status"), "observation_failed");
        }
        pending(
            o,
            "rollback_attempt",
            "rollback_not_done",
            if r.is_null() {
                "rollback_output_invalid".into()
            } else {
                check_reason(&r)
            },
        )
    }
    pub(super) fn tick(&self) -> Value {
        if !observing(&state::load()) {
            return Value::Null;
        }
        if !ready() {
            return skipped("state_dir_unavailable");
        }
        let Some(_lock) = worker_lock() else {
            return skipped("autotune_worker_running");
        };
        let state = state::load();
        if !observing(&state) {
            return Value::Null;
        }
        let o = &state["observation"];
        let Some(rows) = sections() else {
            return skipped("config_unavailable");
        };
        let data = policy::load(&rows);
        let p = &data["policy"];
        if p["mode"] != "auto" {
            return close(o, p, "ended", "mode_changed");
        }
        if clock_bad() {
            return skipped("clock_unsynced");
        }
        let now = at();
        let due = o.number("next_check_at", 0) as u64;
        if now < due && due <= now + policy::STEP {
            return skipped("not_due");
        }
        if now > o.number("deadline", 0) as u64
            || now + policy::STEP < o.number("started_at", 0) as u64
        {
            let why = if o["verdict"] == "passed" {
                "lkg_not_confirmed"
            } else {
                "observation_expired"
            };
            let r = close(o, p, "ended", why);
            if r.on("recorded") {
                self.history(
                    "autotune_observation",
                    "failure",
                    "automatic",
                    &o.s("candidate"),
                );
            }
            return r;
        }
        if let Some(why) = self.blocker(true) {
            return skipped(&why);
        }
        if o["verdict"] == "passed" {
            return self.confirm(o, p);
        }
        let check = self.apply(&["observe", &o.s("apply_started_at")]);
        if check.is_null() {
            return skipped("observe_output_invalid");
        }
        let verdict = match check["status"].as_str() {
            Some("busy" | "interrupted") => return skipped(&check_reason(&check)),
            Some("ended") => {
                if matches!(
                    check["phase"].as_str(),
                    Some("rolled_back" | "needs_attention")
                ) && check.s("apply_reason").starts_with("observation_failed")
                {
                    return close(o, p, &check.s("phase"), "observation_failed");
                }
                return close(o, p, "ended", &check.s("reason"));
            }
            Some(s @ ("ok" | "failed")) => s,
            _ => "inconclusive",
        };
        let mut next = None;
        if !change(o, |s| {
            next = check_entry(&mut s["observation"], &check, verdict, now)
        }) {
            return json!({"result":"failed","reason":"state_write_failed","check":verdict});
        }
        let mut v = match next {
            Some("passed") => self.confirm(o, p),
            Some("rollback") => self.rollback_observation(o, p),
            _ => {
                json!({"result":"observing","reason":check["reason"],"group":o["group"],"candidate":o["candidate"]})
            }
        };
        v["check"] = verdict.into();
        v
    }
}
