use super::*;
use lists::{Answer, Lists};
use network::Network;
const DOMAINS: [&str; 5] = [
    "domain",
    "domain_suffix",
    "domain_keyword",
    "domain_regex",
    "rule_set",
];
const RESOLVE: [&str; 6] = [
    "action",
    "server",
    "strategy",
    "disable_cache",
    "rewrite_ttl",
    "client_subnet",
];
fn without(v: &Value, keys: &[&str]) -> Value {
    let mut out = v.clone();
    if let Some(data) = out.as_object_mut() {
        data.retain(|k, _| !keys.contains(&k.as_str()))
    }
    out
}
fn inbound(r: &Value) -> bool {
    r.is_object()
        && (r["inbound"].is_null() || list(&r["inbound"]).iter().any(|v| v == "tproxy-in"))
}
fn paired(r: &Value, next: &Value) -> bool {
    inbound(next)
        && matches!(next.opt("action", "route").as_str(), "route" | "reject")
        && without(r, &RESOLVE) == without(next, &["action", "outbound", "ip_cidr", "network"])
}
fn port(r: &Value, p: u64) -> bool {
    (r["port"].is_null() && r["port_range"].is_null())
        || list(&r["port"])
            .iter()
            .any(|v| decimal(&text(v)) == Some(p))
        || list(&r["port_range"]).iter().any(|v| {
            v.as_str()
                .and_then(|s| s.split_once(':'))
                .is_some_and(|(lo, hi)| {
                    (lo.is_empty() || decimal(lo).is_some_and(|a| p >= a))
                        && (hi.is_empty() || decimal(hi).is_some_and(|b| p <= b))
                })
        })
}
fn cidr(s: &str, ip: &str) -> bool {
    !ip.is_empty()
        && Network::parse(s)
            .zip(Network::parse(ip))
            .is_some_and(|(outer, addr)| outer.contains(&addr))
}
fn suffix(host: &str, s: &str) -> bool {
    if s.starts_with('.') {
        host.len() > s.len() && host.ends_with(s)
    } else {
        host == s
            || host
                .strip_suffix(s)
                .is_some_and(|raw| raw.len() > 1 && raw.ends_with('.'))
    }
}
fn local(ip: &str) -> bool {
    ip.parse::<std::net::Ipv4Addr>().is_ok_and(|v| {
        matches!(
            v.octets(),
            [0 | 10 | 127 | 224.., ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        )
    })
}
struct Pass<'a> {
    lists: &'a mut Lists,
    tables: std::collections::HashMap<&'a str, &'a Value>,
}
type Match = std::result::Result<bool, String>;
impl Pass<'_> {
    fn rule(&mut self, r: &Value, t: &Target) -> Match {
        if r["type"] == "logical" || r.on("invert") {
            return Err("logical_rule".into());
        }
        for key in r.as_object().into_iter().flat_map(|m| m.keys()) {
            if !matches!(
                key.as_str(),
                "action"
                    | "outbound"
                    | "inbound"
                    | "domain"
                    | "domain_suffix"
                    | "domain_keyword"
                    | "domain_regex"
                    | "ip_cidr"
                    | "rule_set"
                    | "source_ip_cidr"
                    | "source_mac_address"
                    | "port"
                    | "port_range"
                    | "network"
                    | "protocol"
                    | "tls_fragment"
                    | "tls_record_fragment"
                    | "tls_fragment_fallback_delay"
                    | "tls_spoof"
                    | "tls_spoof_method"
            ) {
                return Err(format!("unknown_rule_field:{key}"));
            }
        }
        if !r["network"].is_null() && !list(&r["network"]).iter().any(|v| v == &t.network)
            || !port(r, t.port)
        {
            return Ok(false);
        }
        if !r["protocol"].is_null() {
            if t.network == "tcp"
                && list(&r["protocol"])
                    .iter()
                    .all(|p| matches!(p.as_str(), Some("quic" | "dtls" | "stun" | "bittorrent")))
            {
                return Ok(false);
            }
            return Err("protocol_matcher".into());
        }
        let host = t.host.as_str();
        let mut dest = false;
        let mut unknown = false;
        let mut hit = false;
        for key in [
            "domain",
            "domain_suffix",
            "domain_keyword",
            "domain_regex",
            "ip_cidr",
            "rule_set",
        ] {
            for v in list(&r[key]) {
                dest = true;
                if hit {
                    break;
                }
                let item = text(v);
                match key {
                    "domain" => hit = !host.is_empty() && item == host,
                    "domain_suffix" => hit = !host.is_empty() && suffix(host, &item),
                    "domain_keyword" => hit = !host.is_empty() && host.contains(&item),
                    "domain_regex" => unknown = true,
                    "ip_cidr" => hit = !t.fakeip && cidr(&item, &t.ip),
                    _ => {
                        for q in [host, if t.fakeip { "" } else { &t.ip }]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                        {
                            if q.starts_with('-')
                                || !q
                                    .bytes()
                                    .all(|c| c.is_ascii_alphanumeric() || b"._:-".contains(&c))
                            {
                                unknown = true;
                                continue;
                            }
                            let Some(entry) = self.tables.get(item.as_str()) else {
                                unknown = true;
                                continue;
                            };
                            match self.lists.holds(entry, q) {
                                Answer::Hit => {
                                    hit = true;
                                    break;
                                }
                                Answer::Unknown => unknown = true,
                                _ => (),
                            }
                        }
                    }
                }
            }
        }
        if !hit && unknown {
            return Err("undecidable_matcher".into());
        }
        if dest && !hit {
            return Ok(false);
        }
        if !r["source_mac_address"].is_null() {
            return Err("source_mac_rule".into());
        }
        if !r["source_ip_cidr"].is_null() {
            if t.source.is_empty() {
                return Err("source_scoped_rule".into());
            }
            return Ok(list(&r["source_ip_cidr"])
                .iter()
                .any(|v| cidr(&text(v), &t.source)));
        }
        Ok(true)
    }
    fn address(&mut self, r: &Value, addr: &Target) -> Match {
        if DOMAINS.iter().any(|k| !r[*k].is_null()) && r["ip_cidr"].is_null() {
            return Ok(false);
        }
        self.rule(&without(r, &DOMAINS), addr)
    }
    // Some rule sets can participate in multiple interception points.
    // Only report a decision if every possible first match agrees.
    fn interception(&mut self, rules: &[Value], addr: &Target) -> Option<Option<usize>> {
        let mut possible = None;
        for (i, r) in rules.iter().enumerate().filter(|(_, v)| inbound(v)) {
            let action = r.opt("action", "route");
            if !matches!(action.as_str(), "route" | "reject") {
                continue;
            }
            let bypass = (action == "route" && r["outbound"] == "bypass-out").then_some(i);
            let holds = !r["rule_set"].is_null()
                && self.rule(
                    &without(
                        r,
                        &[
                            "domain",
                            "domain_suffix",
                            "domain_keyword",
                            "domain_regex",
                            "ip_cidr",
                        ],
                    ),
                    addr,
                ) != Ok(false);
            if !holds && !self.address(r, addr).ok()? {
                continue;
            }
            if let Some(first) = possible {
                if Option::<usize>::is_some(&first) != bypass.is_some() {
                    return None;
                }
            } else {
                possible = Some(bypass)
            }
            if !holds {
                return possible;
            }
        }
        None
    }
    fn owner(&mut self, config: &Value, rules: &[Value], t: &Target) -> Value {
        let addr = Target {
            host: String::new(),
            ..t.clone()
        };
        let outbound = |i: usize| json!({"decided":true,"kind":"outbound","outbound":rules[i]["outbound"],"rule":i,"source_scoped":!rules[i]["source_ip_cidr"].is_null()});
        for (i, r) in rules.iter().enumerate().filter(|(_, r)| inbound(r)) {
            let undecided = |reason: &str| json!({"decided":false,"reason":reason,"rule":i});
            let action = r.opt("action", "route");
            match action.as_str() {
                "hijack-dns" => {
                    let mut dns = without(r, &["action"]);
                    if list(&dns["protocol"]).iter().all(|p| p == "dns") {
                        remove(&mut dns, "protocol")
                    }
                    if dns
                        .as_object()
                        .is_some_and(|m| m.keys().any(|k| k != "inbound"))
                        && self.rule(&dns, t) != Ok(false)
                    {
                        return undecided("dns_hijack");
                    }
                    continue;
                }
                "resolve" => {
                    if !t.fakeip || self.rule(&without(r, &RESOLVE), t) == Ok(false) {
                        continue;
                    }
                    if rules
                        .get(i + 1)
                        .is_some_and(|next| paired(r, next) && self.rule(next, t) != Ok(false))
                    {
                        continue;
                    }
                    return undecided("resolve_rule");
                }
                "route" | "reject" => (),
                _ => continue,
            }
            match self.rule(r, t) {
                Ok(false) => continue,
                Err(reason) => {
                    let mut v = undecided(&reason);
                    v["sources"] = if reason == "source_scoped_rule" {
                        json!(list(&r["source_ip_cidr"]))
                    } else {
                        Value::Null
                    };
                    return v;
                }
                _ => (),
            }
            if !t.fakeip && local(&t.ip) {
                return undecided("local_address_not_intercepted");
            }
            if !t.fakeip && self.address(r, &addr) != Ok(true) {
                match self.interception(rules, &addr) {
                    Some(Some(j)) => return outbound(j),
                    None => return undecided("real_address_interception_unknown"),
                    Some(None) => (),
                }
            }
            if action == "reject" {
                return json!({"decided":true,"kind":"reject","rule":i});
            }
            return outbound(i);
        }
        json!({"decided":true,"kind":"final","outbound":config["route"]["final"],"rule":null})
    }
}
#[cfg(feature = "test-fixtures")]
pub(in crate::router) fn rule_fixture(rule: &Value, t: &Target) -> Value {
    let mut lists = Lists::default();
    let mut pass = Pass {
        lists: &mut lists,
        tables: Default::default(),
    };
    match pass.rule(rule, t) {
        Ok(true) => "match".into(),
        Ok(false) => "no".into(),
        Err(reason) => reason.into(),
    }
}

pub(super) fn owner(c: &Value, t: &Target, lists: &mut Lists) -> Value {
    let unknown = |reason: &str| json!({"decided":false,"reason":reason});
    let Some(rules) = c["route"]["rules"].as_array() else {
        return unknown("singbox_config_unavailable");
    };
    if [&t.ip, &t.source]
        .iter()
        .any(|s| !s.is_empty() && s.parse::<std::net::Ipv4Addr>().is_err())
    {
        return unknown("ipv6_not_modelled");
    }
    if t.fakeip && t.host.is_empty() {
        return unknown("fakeip_domain_unknown");
    }
    lists.reset();
    let tables = list(&c["route"]["rule_set"])
        .iter()
        .filter_map(|e| Some((e["tag"].as_str()?, e)))
        .collect();
    Pass { lists, tables }.owner(c, rules, t)
}
