//! Adapters for seeded property checks and scheduler tests on a host.
use super::*;

fn observe(input: &Value) -> Value {
    let policy = &input["policy"];
    let mut group = input["initial"].clone();
    let mut steps = Vec::new();
    for (i, obs) in input.items("observations").iter().enumerate() {
        let now = input["now"].as_u64().unwrap_or(1000) + i as u64;
        let trigger = if obs.on("manual") {
            "manual"
        } else {
            "schedule"
        };
        group = decision::observe(&group, obs, obs, policy, now, trigger);
        let reason = decision::decide(policy, trigger, obs, &group, input, now);
        let pending = &group["pending"];
        steps.push(json!({
            "apply":reason.is_none(), "reason":reason, "ready":group["ready"],"ready_auto":group["ready_auto"],
            "required":group["required"],"pending":pending,"candidate":pending["candidate"],
            "scheduled":pending.number("scheduled",0),"count":pending.number("count",0),
            "events":group.items("events").iter().map(|e|e.s("event")).collect::<Vec<_>>(),
        }));
    }
    json!({"group":group,"steps":steps})
}

pub(in crate::router) fn recover() -> Value {
    let mut from = Value::Null;
    let written = state::update(|s| from = s["recovered_from"].clone());
    let again = state::load();
    json!({"from":from,"written":written,"again_from":again["recovered_from"],"again_at":again["recovered_at"]})
}

pub(in crate::router) fn batch(mode: &str, input: &Value) -> Option<Value> {
    let candidate = input.s("candidate");
    let now = input["now"].as_u64().unwrap_or_default();
    let mut group = input["group"].clone();
    Some(match mode {
        "select" => super::super::select::evaluate(input.as_array()?),
        "observe" => observe(input),
        "decision" => {
            group["result"] = input["result"].clone();
            group["cooldowns"][input["result"].s("candidate")] = input["cooldown_until"].clone();
            let reason = decision::decide(
                &input["policy"],
                &input.s("trigger"),
                input,
                &group,
                input,
                now,
            );
            json!({"apply":reason.is_none(),"reason":reason})
        }
        "outcome" => decision::outcome(input),
        "start-cooldown" => {
            decision::cooldown(&mut group, &candidate, input, now);
            group
        }
        "cooling" => decision::cooling(&group, &candidate, now).into(),
        _ => return None,
    })
}

pub(in crate::router) fn inspect(router: &Router, mode: &str, data: &Value) -> Result<Value> {
    Ok(match mode {
        "load" => state::load(),
        "rotate" => json!(state::update(|s| s["rotation"] = data["rotation"].clone())),
        "rewrite" => json!(state::update(|_| {})),
        "full" => state::full(&data.s("id")),
        "record" => {
            let id = data.s("id");
            if !state::valid(&id) {
                return Ok(Value::Null);
            }
            let summary = state::summarize(data, data, &data.s("group"), &data["result"], at());
            require(state::update(|s| s["targets"][&id] = summary.clone()))?;
            summary
        }
        "aggregate" => {
            let catalog = catalog::Catalog::load(router)?;
            let mut results = json!({});
            for (key, row) in data.as_object().ok_or_else(|| invalid("Invalid groups"))? {
                let mut entries = json!({});
                let mut ids = vec![];
                for target in row.items("measurements") {
                    let id = target.s("id");
                    entries[&id] = target["summary"].clone();
                    ids.push(id);
                }
                let group = json!({"targets":ids,"current":row["current"]});
                results[key] = groups::aggregate(&catalog, &[], "main", &group, &entries);
            }
            results
        }
        _ => return Err(invalid("Unknown autotune test mode")),
    })
}

// Inject an unrelated mutation into the real, in-memory libuci package,
// or let the test interrupt generation before any change is published.
pub(in crate::router) fn before_export(data: &mut prokop_uci::Package, package: &str, key: &str) {
    if let Some(path) = env::var_os("PROKOP_TEST_UCI_EXPORT_LOG") {
        if let Ok(mut log) = fs::OpenOptions::new().create(true).append(true).open(path) {
            use std::io::Write;
            let _ = writeln!(log, "{package}.{key}");
        }
    }
    if env::var_os("PROKOP_TEST_UCI_DELAY").is_some() {
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    if env::var_os("PROKOP_TEST_UCI_EXTRA").is_some() {
        assert!(data.set("settings.dns_server", "9.9.9.9"));
    }
}
