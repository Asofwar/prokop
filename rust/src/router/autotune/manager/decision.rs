//! A manual measurement can confirm a recommendation for the UI. Only
//! scheduled measurements at apply_min_confidence count towards auto-apply.
use super::*;

pub(super) fn empty() -> Value {
    json!({"pending":null,"fingerprint":null,"last":null,"cooldowns":{},"last_apply":null})
}
pub(super) fn reset(g: &mut Value) {
    update(g, json!({"pending":null,"ready":false,"ready_auto":false}));
}
fn limit(p: &Value, now: u64) -> u64 {
    now.saturating_add(p.number("cooldown_seconds", 0) as u64)
}
pub(super) fn cooldown(g: &mut Value, candidate: &str, p: &Value, now: u64) {
    if !g["cooldowns"].is_object() {
        g["cooldowns"] = json!({});
    }
    if let Some(m) = g["cooldowns"].as_object_mut() {
        m.retain(|_, t| t.as_u64().is_some_and(|s| s > now));
    }
    g["cooldowns"][candidate] = limit(p, now).into();
}
pub(super) fn cooling(g: &Value, candidate: &str, now: u64) -> bool {
    g["cooldowns"][candidate].as_u64().is_some_and(|t| t > now)
}
pub(super) fn applied(g: &mut Value, record: &Value, p: &Value) {
    if !g.is_object() {
        *g = empty();
    }
    if record["outcome"].on("cooldown") {
        cooldown(g, &record.s("candidate"), p, at());
    }
    if record["outcome"].on("reset") {
        reset(g);
    }
    g["last_apply"] = record.clone();
}
pub(super) fn confident(obs: &Value, p: &Value, key: &str) -> bool {
    policy::confidence(&obs.s("confidence")) >= policy::confidence(&p.opt(key, "high"))
}
pub(super) fn observe(
    prior: &Value,
    obs: &Value,
    group: &Value,
    p: &Value,
    now: u64,
    trigger: &str,
) -> Value {
    let mut g = empty();
    update(&mut g, prior.clone());
    let mut pending = g["pending"].take();
    let mut events = vec![];
    let required = p.number("confirmations", 3).max(1);
    if !g["fingerprint"].is_null()
        && !group["fingerprint"].is_null()
        && g["fingerprint"] != group["fingerprint"]
        && pending.is_object()
    {
        events.push(json!({"event":"reset_rule_changed","candidate":pending["candidate"]}));
        pending = Value::Null;
    }
    if p.number("cooldown_seconds", 0) > 0 {
        if let Some(map) = g["cooldowns"].as_object_mut() {
            let until = limit(p, now);
            for v in map.values_mut() {
                if v.as_u64().is_some_and(|t| t > until) {
                    *v = until.into();
                }
            }
        }
    }
    let candidate = obs.s("candidate");
    let status = obs.s("status");
    match status.as_str() {
        "recommendation" if !candidate.is_empty() => {
            let same = pending["candidate"] == candidate;
            if !same && pending.is_object() {
                events.push(json!({"event":"result_changed","previous":pending["candidate"],"candidate":candidate}));
                pending = Value::Null;
            }
            let event = if confident(obs, p, "min_confidence") {
                let scheduled =
                    i64::from(trigger == "schedule" && confident(obs, p, "apply_min_confidence"));
                if same {
                    let count = pending.number("count", 0).saturating_add(1).min(required);
                    let n = pending
                        .number("scheduled", 0)
                        .saturating_add(scheduled)
                        .min(required);
                    update(
                        &mut pending,
                        json!({"count":count,"scheduled":n,"confidence":obs["confidence"],"last_seen":now,"inconclusive_streak":0}),
                    );
                    if count >= required {
                        "ready"
                    } else {
                        "confirmed"
                    }
                } else {
                    pending = json!({"candidate":candidate,"count":1,"scheduled":scheduled,"confidence":obs["confidence"],
                        "first_seen":now,"last_seen":now,"inconclusive_streak":0});
                    if required == 1 {
                        "ready"
                    } else {
                        "started"
                    }
                }
            } else {
                "confidence_too_low"
            };
            events.push(
                json!({"event":event,"candidate":candidate,"count":pending.number("count",0)}),
            );
        }
        "inconclusive" if !pending.is_object() => events.push(json!({"event":"inconclusive"})),
        "inconclusive" if pending.number("inconclusive_streak", 0) > 0 => {
            events.push(json!({"event":"reset_inconclusive","candidate":pending["candidate"]}));
            pending = Value::Null;
        }
        "inconclusive" => {
            pending["inconclusive_streak"] = 1.into();
            events.push(json!({"event":"inconclusive_kept","candidate":pending["candidate"],"count":pending["count"]}));
        }
        _ => {
            let code = if status == "no_change" {
                "already_active"
            } else {
                status.as_str()
            };
            events.push(if pending.is_object() {
                json!({"event":format!("reset_{code}"),"candidate":pending["candidate"]})
            } else {
                json!({"event":code})
            });
            pending = Value::Null;
        }
    }
    // An observation without a rule ID must not erase the last known ID.
    // Otherwise an intervening probe can silently transfer a confirmation.
    if !group["fingerprint"].is_null() {
        g["fingerprint"] = group["fingerprint"].clone();
    }
    update(
        &mut g,
        json!({"label":group["label"],"targets":group["targets"],"current":group["current"],
        "source_scoped":group["source_scoped"],"pending":pending,"events":events,"ready":pending.number("count",0)>=required,
        "ready_auto":pending.number("scheduled",0)>=required,"required":required,"result":obs,
        "last":{"status":obs["status"],"candidate":obs["candidate"],"confidence":obs["confidence"],"reason":obs["reason"],"at":now,"trigger":trigger}}),
    );
    g
}

pub(super) fn decide(
    p: &Value,
    trigger: &str,
    source: &Value,
    g: &Value,
    state: &Value,
    now: u64,
) -> Option<String> {
    let r = &g["result"];
    let limit = p.number("max_applies_per_day", 0) as usize;
    let daily = || {
        state
            .items("applies")
            .iter()
            .filter(|a| {
                a["counted"] == true
                    && a["at"]
                        .as_u64()
                        .is_some_and(|t| t > now.saturating_sub(86400))
            })
            .count()
    };
    let why = if p["mode"] != "auto" {
        "mode_not_auto"
    } else if trigger != "schedule" {
        "manual_run"
    } else if r["status"] == "not_applicable" {
        return Some(format!("plan_not_applicable:{}", r.s("reason")));
    } else if r["status"] != "recommendation" || r.s("candidate").is_empty() {
        "no_recommendation"
    } else if r["candidate"] == "direct" {
        "direct_not_applicable"
    } else if source["custom"] == true {
        "custom_strategy_kept"
    } else if !confident(r, p, "apply_min_confidence") {
        "confidence_too_low"
    } else if g["ready_auto"] != true {
        "not_confirmed"
    } else if cooling(g, &r.s("candidate"), now) {
        "candidate_in_cooldown"
    } else if state["recovered_at"]
        .as_u64()
        .is_some_and(|t| now < self::limit(p, t))
    {
        "state_recovered"
    } else if limit == 0 {
        "applies_disabled"
    } else if daily() >= limit {
        "daily_limit_reached"
    } else if observing(state) {
        "observation_in_progress"
    } else {
        return None;
    };
    Some(why.into())
}

pub(super) fn outcome(r: &Value) -> Value {
    let status = r["status"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    let (counted, cooldown, reset, history) = match status {
        "applied" => (true, false, true, Some("success")),
        "rolled_back" => {
            let counted = !matches!(
                r["reason"].as_str(),
                Some("verification_network_unavailable" | "verification_clock_problem")
            );
            (
                counted,
                counted && r["reason"] != "application_unverified",
                true,
                Some("recovered"),
            )
        }
        "no_change_required" => (false, false, true, None),
        "stale" | "busy" => (false, false, false, None),
        _ => (true, true, true, Some("failure")),
    };
    json!({"status":status,"counted":counted,"cooldown":cooldown,"reset":reset,"history":history})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_fingerprint_cannot_carry_confirmations_to_a_new_rule() {
        let policy =
            json!({"confirmations":2, "min_confidence":"high", "apply_min_confidence":"high"});
        let sample = json!({"status":"recommendation","candidate":"fake","confidence":"high"});
        let mut group = empty();
        for (i, key) in [Some("old"), None, Some("new")].iter().enumerate() {
            group = observe(
                &group,
                &sample,
                &json!({"fingerprint":key}),
                &policy,
                1000 + i as u64,
                "schedule",
            );
        }
        assert_eq!(group["fingerprint"], "new");
        assert_eq!(group["pending"]["count"], 1);
        assert_eq!(group["ready_auto"], false);
        assert_eq!(group["events"][0]["event"], "reset_rule_changed");
    }
}
