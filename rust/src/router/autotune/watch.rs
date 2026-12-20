use super::*;
pub(super) fn judge(p: &Value, minimum: u64) -> Value {
    let bytes = p.number("size_download", 0) as u64;
    let ms = p.number("time_total_ms", 0) as u64;
    let rate = bytes.saturating_mul(1000).checked_div(ms);
    let http = p.number("http_status", 0);
    let class = p["class"].as_str().unwrap_or_default();
    let (status, reason) = match class {
        _ if http != 0 && !(200..300).contains(&http) => ("unknown", "http_status"),
        "transfer_cut" | "tls_failure" | "tcp_reset" | "http_transport_failure" => {
            ("failure", class)
        }
        "success" if p["cut_check"] != "passed" || http == 0 || rate.is_none() => {
            ("unknown", "unverified")
        }
        "success" if rate.is_some_and(|n| n < minimum) => ("failure", "slow_transfer"),
        "success" => ("success", "passed"),
        _ => ("unknown", class),
    };
    json!({"status":status,"reason":reason,"bytes":bytes,"ms":ms,"bytes_per_second":rate})
}

pub(super) fn identity(t: &Value) -> String {
    groups::fingerprint(&json!({"host":t["host"],"large":t["large"],"minimum":t["watch_min_bps"]}))
}
pub(super) fn sample(t: &Value, scoped: bool) -> Value {
    let minimum = t["watch_min_bps"].as_u64().unwrap_or_default();
    if scoped || !t["large"].is_object() || minimum == 0 {
        return json!({"status":"unknown","reason":if scoped{"source_scoped"}else{"missing_object"}});
    }
    let mut options = t["large"].clone();
    options["host"] = t["host"].clone();
    options["production"] = true.into();
    let p = probe::run(&options);
    if !routing::fakeip(&p.s("remote_ip")) {
        return json!({"status":"unknown","reason":"path_unproven"});
    }
    judge(&p, minimum)
}
pub(super) fn measure(targets: &[Value], previous: &Value, scoped: bool, at: u64) -> Value {
    let mut samples = json!({});
    let (mut degraded, mut unknown) = (false, false);
    for t in targets {
        let id = t.s("id");
        let key = identity(t);
        let old = &previous[&id];
        let mut result = sample(t, scoped);
        let failures = if result["status"] == "failure" {
            if old["key"] == key {
                old.number("failures", 0).saturating_add(1)
            } else {
                1
            }
        } else {
            0
        };
        degraded |= failures >= 3;
        unknown |= result["status"] == "unknown";
        result["at"] = at.into();
        result["key"] = key.into();
        result["failures"] = failures.into();
        samples[id] = result;
    }
    json!({"samples":samples,"degraded":degraded,"unknown":unknown})
}
