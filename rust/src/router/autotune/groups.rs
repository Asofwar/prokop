use super::*;
/// Match persisted group keys, including json-c spacing and sorted options.
pub(super) fn fingerprint(options: &Value) -> String {
    let mut canonical = options.clone();
    if let Some(map) = canonical.as_object_mut() {
        map.sort_keys();
    } else {
        canonical = json!({});
    }
    let n = json_text(&canonical).bytes().fold(2166136261u32, |a, b| {
        (a ^ u32::from(b)).wrapping_mul(16777619)
    });
    format!("{n:08x}")
}

pub(super) fn last<'a>(state: &'a Value, t: &Value) -> &'a Value {
    let s = &state["targets"][t.s("id")];
    if s.is_object() && (t["parent"].is_null() || s["host"] == t["host"]) {
        s
    } else {
        &Value::Null
    }
}
fn outside(dns: &Value, r: &Value) -> Option<(&'static str, Value)> {
    let (why, detail) = if dns.number("answers", 0) == 0 {
        ("target_unresolved", Value::Null)
    } else if !dns.on("fakeip") {
        ("target_not_fakeip_routed", Value::Null)
    } else if r["status"] != "decided" {
        ("rule_owner_undecidable", r["reason"].clone())
    } else {
        match r["kind"].as_str() {
            Some("rule") => {
                let why = match r["action"].as_str() {
                    Some("zapret2") => return None,
                    Some("zapret") if !r["zapret"].is_null() => return None,
                    Some("zapret") => "dpi_identity_unproven",
                    Some("byedpi") => "byedpi_isolation_unavailable",
                    Some("singbox_dpi") => "singbox_dpi_not_supported",
                    Some("connection") => "routed_through_connection",
                    _ => "not_a_dpi_rule",
                };
                (why, r["section"].clone())
            }
            Some("direct") => ("no_dpi_rule", Value::Null),
            Some("bypass") => ("bypassed", Value::Null),
            Some("block") => ("blocked", Value::Null),
            _ => ("outbound_without_rule", r["outbound"].clone()),
        }
    };
    Some((why, detail))
}
pub(super) fn watched(g: &Value, targets: &[Value]) -> Vec<Value> {
    targets
        .iter()
        .filter(|t| !t["watch_min_bps"].is_null() && g.items("targets").contains(&t["id"]))
        .cloned()
        .collect()
}
pub(super) fn compute(
    catalog: &catalog::Catalog,
    sections: &[Value],
    targets: &[Value],
    state: &Value,
    limit: bool,
) -> Value {
    let cfg = singbox(sections);
    let mut resolver = routing::Resolver::default();
    if limit {
        let seconds = number_env("PROKOP_AUTOTUNE_GROUPS_LIST_SECONDS", 8);
        resolver.limit(if seconds > 0 { seconds } else { 8 });
    }
    let mut groups = json!({});
    let mut other = vec![];
    let mut summaries = json!({});
    for t in targets {
        let host = t.s("host");
        let id = t.s("id");
        if !t["list_error"].is_null() || !t.on("enabled") {
            other.push(json!({"id":id,"host":host,"reason":t.opt("list_error","target_disabled"),"detail":null}));
            continue;
        }
        let dns = probe::production_dns(&host);
        let mut target = routing::Target::tls(&host, &dns.s("ip"));
        target.assume = true;
        target.fakeip = dns.on("fakeip");
        let r = if target.fakeip {
            resolver.resolve(&cfg, sections, &target, catalog)
        } else {
            Value::Null
        };
        if let Some((why, detail)) = outside(&dns, &r) {
            other.push(json!({"id":id,"host":host,"reason":why,"detail":detail}));
            continue;
        }
        let name = r.s("section");
        let g = &mut groups[&name];
        if g.is_null() {
            let fp = fingerprint(section(sections, &name).map_or(&Value::Null, |s| &s["options"]));
            *g = json!({"label":r["label"],"provider":r["action"],"targets":[],"current":r["dpi"]["strategy"],
               "custom":r["dpi"]["custom"],"fingerprint":fp,"result":null,"source_scoped":false});
        }
        if !r["source_scope"].is_null() {
            g["source_scoped"] = true.into();
        }
        summaries[&id] = last(state, t).clone();
        array(&mut g["targets"]).push(id.into());
    }
    if let Some(items) = groups.as_object_mut() {
        for (name, g) in items {
            let w = watched(g, targets);
            if !w.is_empty() {
                g["fingerprint"]=fingerprint(&json!({"rule":g["fingerprint"],"members":g["targets"],"checks":w.iter().map(watch::identity).collect::<Vec<_>>()})).into();
            }
            g["result"] = aggregate(catalog, sections, name, g, &summaries);
        }
    }
    json!({"groups":groups,"outside":other})
}
fn verdict(mut v: Value, status: &str, reason: &str) -> Value {
    v["status"] = status.into();
    v["reason"] = reason.into();
    v
}
pub(super) fn aggregate(
    catalog: &catalog::Catalog,
    sections: &[Value],
    name: &str,
    g: &Value,
    summaries: &Value,
) -> Value {
    let mut v = json!({"status":"inconclusive","candidate":null,"confidence":null,"representative":null,"reason":null,"conflict":[]});
    let ids = g.list("targets");
    if ids.is_empty() {
        return verdict(v, "inconclusive", "no_targets");
    }
    let conclusive = ids
        .iter()
        .filter(|id| {
            summaries[*id]["status"] == "selected" && !summaries[*id].s("selected").is_empty()
        })
        .collect::<Vec<_>>();
    if conclusive.is_empty() {
        let reasons: std::collections::BTreeSet<_> = ids
            .iter()
            .filter_map(|id| summaries[id]["reason"].as_str().filter(|s| !s.is_empty()))
            .collect();
        let why = match reasons.len() {
            0 => "not_measured",
            1 => reasons.first().copied().unwrap_or_default(),
            _ => "no_conclusive_result",
        };
        return verdict(v, "inconclusive", why);
    }
    let wanted: std::collections::BTreeSet<_> = conclusive
        .iter()
        .filter_map(|id| {
            summaries[*id]["selected"]
                .as_str()
                .filter(|s| *s != "direct")
        })
        .collect();
    let Some(candidate) = wanted.first().copied() else {
        return verdict(v, "direct_stable", "direct_not_applicable");
    };
    let conflict = |id: &String| json!({"target":id,"selected":summaries[id]["selected"]});
    if wanted.len() > 1 {
        v["conflict"] = Value::Array(conclusive.into_iter().map(conflict).collect());
        return verdict(v, "conflict", "targets_need_different_strategies");
    }
    v["candidate"] = candidate.into();
    let unstable = conclusive
        .iter()
        .copied()
        .filter(|id| {
            !summaries[*id]
                .items("candidates")
                .iter()
                .any(|c| c["id"] == candidate && c["stability"] == "stable")
        })
        .map(conflict)
        .collect::<Vec<_>>();
    if !unstable.is_empty() {
        v["conflict"] = Value::Array(unstable);
        return verdict(v, "conflict", "candidate_not_stable_for_all");
    }
    let mut chosen = conclusive
        .into_iter()
        .filter(|id| summaries[*id]["selected"] == candidate)
        .collect::<Vec<_>>();
    chosen.sort_by_key(|id| {
        (
            -policy::confidence(&summaries[*id].s("confidence")),
            (*id).clone(),
        )
    });
    let Some(first) = chosen.first().copied() else {
        return verdict(v, "inconclusive", "no_conclusive_result");
    };
    let mut lowest = summaries[chosen.last().copied().unwrap_or(first)]["confidence"].clone();
    let entry = catalog.find(candidate);
    if entry.is_some_and(|e| e.on("ttl_based")) && lowest == "high" {
        let ips: std::collections::BTreeSet<_> = chosen
            .iter()
            .filter_map(|id| summaries[*id]["ip"].as_str().filter(|ip| !ip.is_empty()))
            .collect();
        if ips.len() < 2 {
            lowest = "medium".into();
            v["confidence_capped"] = "ttl_single_address".into();
        }
    }
    v["confidence"] = lowest;
    v["representative"] = first.clone().into();
    if g["current"] == candidate {
        return verdict(v, "no_change", "candidate_already_active");
    }
    v["status"] = "recommendation".into();
    v["reason"] = summaries[first]["reason"].clone();
    if g["provider"] == "zapret2" {
        return verdict(v, "not_applicable", "zapret2_apply_unsupported");
    }
    if let (Some(entry), Some(row)) = (entry, section(sections, name)) {
        let raw = row["options"].s("nfqws_opt");
        let current = providers::validation::normalize(
            raw.trim(),
            &catalog.constants.s("ZAPRET_DEFAULT_NFQWS_OPT"),
        );
        let splice = strategy::splice(&current, &entry.s("nfqws_opt"));
        if let Some(why) = splice["error"].as_str() {
            return verdict(v, "not_applicable", why);
        }
        if splice["opt"] == current {
            return verdict(v, "no_change", "candidate_already_active");
        }
    }
    v
}

#[test]
fn fingerprints_ignore_option_order_only() {
    let a = fingerprint(&json!({"a":"1","b":"2"}));
    assert_eq!(a, fingerprint(&json!({"b":"2","a":"1"})));
    assert_ne!(a, fingerprint(&json!({"b":"2","a":"3"})));
}
