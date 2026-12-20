//! Dismiss a reply-path rule only if its matcher *proves* that none of
//! the possible replies match. Opaque and dynamic sets stay undecided.
use super::*;

pub(in crate::router::autotune) fn sets(listing: &[Value], table: &str) -> Vec<String> {
    let mut result = Vec::new();
    for row in listing {
        let r = &row["rule"];
        if r["family"] != "inet" || r["table"] != table {
            continue;
        }
        for e in r.items("expr") {
            let m = &e["match"];
            if !matches!(m["left"]["meta"]["key"].as_str(), Some("iif" | "iifname")) {
                continue;
            }
            if let Some(name) = m["right"].as_str().and_then(|s| s.strip_prefix('@')) {
                if !result.iter().any(|v| v == name) {
                    result.push(name.into());
                }
            }
        }
    }
    result
}

fn literals<'a>(m: &'a Value, o: &'a Value) -> Option<&'a [Value]> {
    let r = &m["right"];
    let items = if let Some(key) = r.as_str().and_then(|v| v.strip_prefix('@')) {
        o["sets"][key].as_array()?.as_slice()
    } else if let Some(set) = r["set"].as_array() {
        set.as_slice()
    } else {
        std::slice::from_ref(r)
    };
    for v in items {
        if v.is_i64()
            || v.as_str().is_some_and(|s| !s.contains('*'))
            || v["prefix"].is_object()
            || v["range"][0].is_i64() && v["range"][1].is_i64()
        {
            continue;
        }
        return None;
    }
    Some(items)
}
fn matches_str(values: &[Value], s: &str) -> bool {
    values.iter().any(|v| {
        v == s
            || v["prefix"].is_object()
                && in_prefix(
                    s,
                    &v["prefix"].s("addr"),
                    v["prefix"]["len"].as_u64().unwrap_or(32),
                ) == Some(true)
    })
}
fn span(v: &Value) -> Option<Span> {
    if let Some(n) = v.as_u64() {
        return Some((n, n));
    }
    Some((v["range"][0].as_u64()?, v["range"][1].as_u64()?))
}
fn hits_num(values: &[Value], n: u64) -> bool {
    values
        .iter()
        .filter_map(span)
        .any(|(lo, hi)| (lo..=hi).contains(&n))
}
fn port_fails(values: &[Value], (mut lo, hi): Span, negative: bool) -> bool {
    let mut ranges = values
        .iter()
        .filter_map(span)
        .filter(|&(a, b)| a <= hi && b >= lo);
    if !negative {
        return ranges.next().is_none();
    }
    // A negative match can exclude a range even when it takes several
    // adjacent set elements to cover that range. Avoid expanding the ports.
    let mut covered: Vec<_> = ranges.collect();
    covered.sort_unstable();
    for (a, b) in covered {
        if a > lo {
            return false;
        }
        if b >= hi {
            return true;
        }
        lo = lo.max(b + 1);
    }
    false
}
pub(super) fn fails(m: &Value, o: &Value) -> bool {
    if let Some(found) = mark_match(m, 0) {
        return !found;
    }
    let op = m.opt("op", "==");
    if !matches!(op.as_str(), "==" | "!=" | "in") {
        return false;
    }
    let neg = op == "!=";
    let left = &m["left"];
    let p = &left["payload"];
    let proto = p.s("protocol");
    if matches!(proto.as_str(), "udp" | "icmp" | "ip6" | "icmpv6") {
        return !neg;
    }
    let Some(vals) = literals(m, o) else {
        return false;
    };
    let hit = match left["meta"]["key"].as_str() {
        Some("iif" | "iifname") if !o.s("reply_dev").is_empty() => {
            matches_str(vals, &o.s("reply_dev"))
        }
        Some("l4proto") => matches_str(vals, "tcp") || hits_num(vals, 6),
        Some("nfproto") => matches_str(vals, "ipv4"),
        _ => match (proto.as_str(), p["field"].as_str()) {
            ("tcp" | "th", Some("dport")) => return port_fails(vals, ports(o), neg),
            ("tcp" | "th", Some("sport")) => hits_num(vals, service(o)),
            ("ip", Some("saddr")) if !o.s("target").is_empty() => matches_str(vals, &o.s("target")),
            _ => return false,
        },
    };
    hit == neg
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_port_intervals_must_leave_no_gaps() {
        let mut values = vec![json!({"range":[3,7]}), json!({"range":[0,1]})];
        assert!(!port_fails(&values, (1, 5), true));
        values.push(json!(2));
        assert!(port_fails(&values, (1, 5), true));
        assert!(!port_fails(&values, (1, 5), false));
        assert!(port_fails(&values, (8, 10), false));
    }
}
