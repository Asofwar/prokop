//! Aggregate once per strategy. The presentation ranking includes latency,
//! while selection favours simplicity within the latency tolerance.
use super::*;
use std::collections::BTreeMap;

pub(super) const MIN: usize = 3;
pub(super) const MAX: usize = 7;
pub(super) fn network_failure(probe: &Value) -> bool {
    match probe["class"].as_str() {
        Some("success") => false,
        Some("dns_failure") => true,
        _ => !matches!(probe.s("connect").as_str(), "" | "ok" | "not_attempted"),
    }
}
pub(super) fn stability(ok: usize, total: usize) -> &'static str {
    if total == 0 {
        "failed"
    } else if ok >= MIN && ok * 5 >= total * 4 {
        "stable"
    } else if ok * 2 >= total {
        "unstable"
    } else {
        "failed"
    }
}
pub(super) fn settled_failed(probes: &[Value], remaining: usize) -> bool {
    let successes = probes.iter().filter(|p| p["class"] == "success").count();
    let attempted = probes.iter().filter(|p| !network_failure(p)).count();
    stability(successes + remaining, attempted + remaining) == "failed"
}
fn median(values: &[&Value], key: &str) -> Option<i64> {
    let mut times: Vec<_> = values.iter().map(|v| v.number(key, 0)).collect();
    if times.is_empty() {
        return None;
    }
    times.sort_unstable();
    let hi = times.len() / 2;
    let lo = (times.len() - 1) / 2;
    Some(times[lo] + (times[hi] - times[lo]) / 2 + (times[hi] - times[lo]) % 2)
}
fn aggregate(m: &Value) -> Value {
    let candidate = &m["candidate"];
    let probes = m.items("probes");
    let mut good = Vec::new();
    let mut classes = BTreeMap::<String, usize>::new();
    let mut network = 0usize;
    for probe in probes {
        if probe["class"] == "success" {
            good.push(probe);
        } else {
            *classes.entry(probe.s("class")).or_default() += 1;
        }
        network += usize::from(network_failure(probe));
    }
    let failure_classes: Vec<_> = classes
        .iter()
        .map(|(k, n)| json!({"class":k,"count":n}))
        .collect();
    let attempted = probes.len() - network;
    let success = good.len();
    json!({"id":candidate["id"],"supported":true,"complexity":candidate.number("rank",0),
        "attempted":attempted,"success":success,"failure_count":probes.len()-success,"network_failures":network,
        "success_ratio":if attempted==0{json!(0)}else{json!(success as f64 / attempted as f64)},
        "stability":stability(success,attempted),
        "median_connect_ms":median(&good,"time_connect_ms"),"median_tls_ms":median(&good,"time_appconnect_ms"),
        "median_total_ms":median(&good,"time_total_ms"),"failure_classes":failure_classes})
}
fn rank(v: &Value) -> u8 {
    match v["stability"].as_str() {
        Some("stable") => 0,
        Some("unstable") => 1,
        _ => 2,
    }
}
fn id(v: &Value) -> &str {
    v["id"].as_str().unwrap_or_default()
}
fn ratio(v: &Value) -> f64 {
    v["success_ratio"].as_f64().unwrap_or(0.)
}
fn faster(a: &Value, b: &Value) -> bool {
    a["median_tls_ms"]
        .as_i64()
        .zip(b["median_tls_ms"].as_i64())
        .is_some_and(|(a, b)| a < b - 25.max(b / 5 + i64::from(b % 5 >= 3)))
}
fn choose(candidates: &[Value], clock_problem: bool) -> Value {
    let mut ranking: Vec<_> = candidates.iter().collect();
    ranking.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| ratio(b).total_cmp(&ratio(a)))
            .then_with(|| a["complexity"].as_i64().cmp(&b["complexity"].as_i64()))
            .then_with(|| {
                a["median_tls_ms"]
                    .as_i64()
                    .unwrap_or(1_000_000_000)
                    .cmp(&b["median_tls_ms"].as_i64().unwrap_or(1_000_000_000))
            })
            .then_with(|| id(a).cmp(id(b)))
    });
    let ids: Vec<_> = ranking.iter().map(|v| id(v)).collect();
    let mut result = json!({"status":"inconclusive","selected":null,"reason":null,"confidence":"low","ranking":ids});
    let Some(first) = ranking.first().filter(|s| !clock_problem && rank(s) == 0) else {
        let reason = if clock_problem {
            "clock_problem"
        } else if ranking.is_empty() {
            "no_candidates"
        } else if rank(ranking[0]) == 1 {
            result["leading"] = ranking[0]["id"].clone();
            "no_stable_candidate"
        } else {
            "all_failed"
        };
        set(&mut result, "reason", reason);
        return result;
    };
    let direct = candidates.iter().find(|s| id(s) == "direct");
    let mut pool = candidates
        .iter()
        .filter(|s| rank(s) == 0 && ratio(s) == ratio(first));
    let mut choice = pool.next().unwrap_or(first);
    let mut changed = false;
    for other in pool {
        if faster(other, choice) {
            choice = other;
            changed = true;
        }
    }
    let reason = match direct {
        _ if id(choice) == "direct" => "direct_stable",
        None if changed => "materially_faster",
        None => "simplest_stable",
        Some(v) if rank(v) == 2 => "direct_failed_candidate_stable",
        Some(v) if rank(v) == 1 => "direct_unstable_candidate_stable",
        Some(v) if ratio(v) < ratio(choice) => "candidate_more_reliable_than_direct",
        _ => "materially_faster_than_direct",
    };
    let enough = |s: &Value| s["attempted"].as_u64().unwrap_or_default() >= MIN as u64;
    let full = ratio(choice) == 1. && enough(choice);
    let separated = id(choice) == "direct" || direct.is_none_or(|d| rank(d) == 2 && enough(d));
    set(&mut result, "status", "selected");
    set(&mut result, "selected", id(choice));
    set(&mut result, "reason", reason);
    set(
        &mut result,
        "confidence",
        if full && separated && !changed {
            "high"
        } else {
            "medium"
        },
    );
    result
}
pub(super) fn evaluate(measured: &[Value]) -> Value {
    let clock_problem = measured
        .iter()
        .flat_map(|m| m.items("probes"))
        .any(|p| p["class"] == "clock_problem");
    let mut candidates: Vec<_> = measured.iter().map(aggregate).collect();
    candidates.sort_by(|a, b| {
        a["complexity"]
            .as_i64()
            .cmp(&b["complexity"].as_i64())
            .then_with(|| id(a).cmp(id(b)))
    });
    let mut chosen = choose(&candidates, clock_problem);
    chosen["candidates"] = Value::Array(candidates);
    chosen["policy"] = json!({"stable_ratio":0.8,"unstable_ratio":0.5,"min_probes":MIN,
        "max_probes":MAX,"min_stable_successes":MIN,"latency_metric":"median_tls_ms",
        "latency_tolerance_ms":25,"latency_tolerance_ratio":0.20});
    chosen
}
pub(super) fn schedule(ids: &[String], rounds: usize) -> Vec<Vec<String>> {
    (0..rounds)
        .map(|r| {
            ids.iter()
                .cycle()
                .skip(r % ids.len().max(1))
                .take(ids.len())
                .cloned()
                .collect()
        })
        .collect()
}
pub(in crate::router) fn action(_: &Router, args: &[&str]) -> Result<u8> {
    match arg(args, 0) {
        "evaluate" => {
            let input = read_json(arg(args, 1));
            let measured = input
                .as_array()
                .ok_or_else(|| invalid("invalid measurement input"))?;
            println!("{}", json_text(&evaluate(measured)));
        }
        "schedule" => {
            let ids: Vec<_> = arg(args, 1).split(',').map(str::to_string).collect();
            let n = arg(args, 2);
            let rounds = if n.is_empty() {
                MIN
            } else {
                n.parse().unwrap_or(0)
            };
            require(rounds <= 1024 && ids.len().saturating_mul(rounds) <= 65536)?;
            println!("{}", json_text(&json!(schedule(&ids, rounds))));
        }
        _ => {
            return Err(invalid(
                "Usage: autotune/select <evaluate measured.json|schedule ids rounds>",
            ))
        }
    }
    Ok(0)
}

#[test]
fn settled_failures_require_enough_non_network_evidence() {
    let failed = json!({"class":"tcp_reset","connect":"ok"});
    let ok = json!({"class":"success","connect":"ok"});
    let net = json!({"class":"connect_timeout","connect":"timeout"});
    assert!(!settled_failed(std::slice::from_ref(&failed), 2));
    assert!(settled_failed(&[failed.clone(), failed.clone()], 1));
    assert!(!settled_failed(&[net.clone(), net], 1));
    let mut results = vec![ok, failed.clone(), failed.clone(), failed.clone()];
    assert!(!settled_failed(&results, 3));
    results.push(failed);
    assert!(settled_failed(&results, 2));
}
