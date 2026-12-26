//! UCI policy and target parsing is shared by the scheduler, verification
//! and UI reads. Invalid overrides fall back per option, with a diagnostic.
use super::*;
pub(super) const MAX: usize = 16;
pub(super) const STEP: u64 = 900;
pub(super) const SAMPLE: u64 = 3;
pub(super) const MAX_SAMPLE: usize = 8;
pub(super) fn defaults() -> Value {
    json!({"mode":"off","interval":"6h","confirmations":3,"min_confidence":"high","max_applies_per_day":1,"cooldown":"24h","probes":5,"observation":"1h"})
}
fn seconds(mut s: &str) -> Option<u64> {
    let mut total = 0u64;
    while !s.is_empty() {
        let n = s.bytes().take_while(u8::is_ascii_digit).count();
        let scale = match s.as_bytes().get(n)? {
            b's' => 1,
            b'm' => 60,
            b'h' => 3600,
            b'd' => 86400,
            _ => return None,
        };
        total = total.checked_add(decimal(&s[..n])?.checked_mul(scale)?)?;
        s = &s[n + 1..];
    }
    (total > 0).then_some(total)
}
pub(super) fn check(k: &str, v: &str) -> std::result::Result<Value, &'static str> {
    match k {
        "mode" => matches!(v, "off" | "recommend" | "auto")
            .then(|| v.into())
            .ok_or("invalid_mode"),
        "min_confidence" => matches!(v, "medium" | "high")
            .then(|| v.into())
            .ok_or("invalid_confidence"),
        "interval" | "cooldown" | "observation" => {
            let range = match k {
                "interval" => 3600..=7 * 86400,
                "cooldown" => 3600..=30 * 86400,
                _ => 1800..=43200,
            };
            let n = seconds(v).ok_or("invalid_duration")?;
            range
                .contains(&n)
                .then(|| v.into())
                .ok_or("duration_out_of_range")
        }
        "confirmations" | "max_applies_per_day" | "probes" => {
            let range = match k {
                "confirmations" => 2..=10,
                "probes" => 3..=7,
                _ => 0..=5,
            };
            let n = decimal(v).ok_or("invalid_number")?;
            range
                .contains(&n)
                .then(|| n.into())
                .ok_or("number_out_of_range")
        }
        _ => Err("unknown_option"),
    }
}
pub(in crate::router) fn valid_path(path: &str) -> bool {
    path.starts_with('/')
        && path.len() <= 201
        && path
            .bytes()
            .all(|x| x.is_ascii_alphanumeric() || b"._~/-".contains(&x))
}
pub(super) fn large(path: &str, bytes: &str) -> std::result::Result<Value, &'static str> {
    if path.is_empty() {
        return if bytes.is_empty() {
            Ok(Value::Null)
        } else {
            Err("large_bytes_without_path")
        };
    }
    if !valid_path(path) {
        return Err("invalid_large_path");
    }
    let n = if bytes.is_empty() {
        probe::DEFAULT_BYTES
    } else {
        decimal(bytes).unwrap_or_default()
    };
    if !(probe::FLOOR..=probe::MAX_BYTES).contains(&n) {
        return Err("invalid_large_bytes");
    }
    Ok(json!({"path":path,"min_bytes":n}))
}
pub(super) fn rate(v: &str) -> Option<u64> {
    decimal(v).filter(|n| (1..=100_000_000).contains(n))
}
pub(super) fn valid_id(id: &str) -> bool {
    (1..=32).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}
pub(super) fn valid_tag(tag: &str) -> bool {
    (1..=96).contains(&tag.len())
        && tag
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}
pub(super) fn sample(s: &str) -> Option<u64> {
    decimal(s).filter(|n| (1..=MAX_SAMPLE as u64).contains(n))
}
pub(super) fn confidence(s: &str) -> i8 {
    match s {
        "high" => 2,
        "medium" => 1,
        "low" => 0,
        _ => -1,
    }
}
fn target(
    s: &Value,
    count: usize,
    errors: &mut Vec<Value>,
) -> std::result::Result<Value, &'static str> {
    let o = &s["options"];
    let host = o.s("host").to_ascii_lowercase();
    let resolver = o.s("resolver");
    let tag = o.s("rule_set");
    let n = o.s("sample");
    let mut pins = match &o["pin"] {
        Value::Null => vec![],
        Value::Array(v) => v
            .iter()
            .map(|p| text(p).to_ascii_lowercase())
            .collect::<Vec<_>>(),
        p => vec![text(p).to_ascii_lowercase()],
    };
    let list = !tag.is_empty();
    if !valid_id(&s.s("name")) {
        return Err("invalid_target_id");
    }
    if list {
        if !host.is_empty() {
            return Err("host_and_rule_set");
        }
        if !valid_tag(&tag) {
            return Err("invalid_rule_set");
        }
        if !n.is_empty() && sample(&n).is_none() {
            return Err("invalid_sample");
        }
        if pins.len() > MAX_SAMPLE || pins.iter().any(|p| !probe::valid_host(p)) {
            return Err("invalid_pin");
        }
    } else if !probe::valid_host(&host) {
        return Err("invalid_host");
    }
    if !resolver.is_empty() && !probe::ipv4(&resolver) {
        return Err("invalid_resolver");
    }
    if list && (!o.s("large_path").is_empty() || !o.s("large_bytes").is_empty()) {
        return Err("large_path_needs_host");
    }
    let large = large(&o.s("large_path"), &o.s("large_bytes"))?;
    if count >= MAX {
        return Err("too_many_targets");
    }
    let mut t = json!({"id":s["name"],"host":(!list).then_some(host),"enabled":routing::config::enabled(s),"resolver":(!resolver.is_empty()).then_some(resolver)});
    if !large.is_null() {
        t["large"] = large;
    }
    if !list && !o.s("watch_min_bps").is_empty() {
        t["watch_min_bps"] = rate(&o.s("watch_min_bps"))
            .unwrap_or_else(|| {
                errors.push(json!({"target":s["name"],"error":"invalid_watch_rate"}));
                0
            })
            .into();
    }
    if list {
        t["rule_set"] = tag.into();
        t["sample"] = sample(&n).unwrap_or(SAMPLE).into();
        let mut known = std::collections::HashSet::new();
        pins.retain(|p| known.insert(p.clone()));
        t["pins"] = json!(pins);
    }
    Ok(t)
}
pub(super) fn load(sections: &[Value]) -> Value {
    let options = sections
        .iter()
        .rfind(|s| s["type"] == "autotune" && s["name"] == "autotune")
        .map_or(&Value::Null, |s| &s["options"]);
    let mut policy = defaults();
    let mut errors = vec![];
    if let Some(fields) = policy.as_object_mut() {
        for (k, value) in fields.iter_mut() {
            let raw = options.s(k);
            if raw.is_empty() {
                continue;
            }
            match check(k, &raw) {
                Ok(v) => *value = v,
                Err(e) => errors.push(json!({"option":k,"error":e})),
            }
        }
    }
    for k in ["interval", "cooldown", "observation"] {
        policy[format!("{k}_seconds")] = seconds(&policy.s(k)).into();
    }
    policy["observation_checks"] = policy["observation_seconds"]
        .as_u64()
        .unwrap_or_default()
        .div_ceil(STEP)
        .max(2)
        .into();
    policy["apply_min_confidence"] = "high".into();
    let mut targets = vec![];
    for s in sections.iter().filter(|s| s["type"] == "autotune_target") {
        match target(s, targets.len(), &mut errors) {
            Ok(t) => targets.push(t),
            Err(e) => errors.push(json!({"target":s["name"],"error":e})),
        }
    }
    json!({"policy":policy,"targets":targets,"errors":errors})
}
