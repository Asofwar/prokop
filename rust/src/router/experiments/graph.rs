use super::*;
use generator::dns::{bootstrap, Selection, BOOT};
use std::collections::{HashMap, HashSet};

pub(super) fn resolver(doc: &Value, settings: &Value) -> Option<Value> {
    let active = doc["dns"]
        .items("servers")
        .iter()
        .rev()
        .find(|s| s["tag"] == BOOT);
    let fallback;
    let server = if let Some(s) = active.filter(|s| s["type"] == "udp") {
        s
    } else {
        let state = read_json(env_or(
            "PROKOP_DNS_FAILOVER_STATE_FILE",
            "/var/run/prokop/dns-failover.json",
        ));
        let choice = Selection::load(settings, &state, false).ok()?;
        fallback = bootstrap(BOOT, &choice.boot[choice.boot_index]);
        &fallback
    };
    let ip = server["server"].as_str()?;
    ip.parse::<std::net::IpAddr>().ok()?;
    let port = if server["server_port"].is_null() {
        53
    } else {
        server["server_port"].as_u64()?
    };
    (1..=65535)
        .contains(&port)
        .then(|| json!({"server":ip,"server_port":port}))
}
fn index(v: &[Value]) -> HashMap<&str, &Value> {
    v.iter()
        .filter_map(|s| Some((s["tag"].as_str()?, s)))
        .collect()
}
// An interface resolver may detour through that very interface. Track
// visited tags independently in each namespace and build in post-order.
enum Task<'a> {
    Outbound(&'a str),
    Dns(&'a str),
    Emit(bool, Value),
}
pub(super) fn config(doc: &Value, target: &str, resolver: &Value) -> Option<Value> {
    let outbound = index(doc.items("outbounds"));
    let dns = index(doc["dns"].items("servers"));
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut servers = vec![
        json!({"type":"udp","tag":"probe-dns","server":resolver["server"],"server_port":resolver["server_port"]}),
    ];
    let mut tasks = vec![Task::Outbound(target)];
    while let Some(item) = tasks.pop() {
        let (is_dns, tag) = match item {
            Task::Emit(dns, v) => {
                if dns {
                    servers.push(v)
                } else {
                    out.push(v)
                }
                continue;
            }
            Task::Dns(tag) => (true, tag),
            Task::Outbound(tag) => (false, tag),
        };
        if !seen.insert((is_dns, tag)) {
            continue;
        }
        let source = if is_dns {
            *dns.get(tag)?
        } else {
            *outbound.get(tag)?
        };
        if is_dns && (source["type"] == "fakeip" || tag == "probe-dns") {
            return None;
        }
        let mut obj = source.clone();
        let mut pending = None;
        if !is_dns && !source["server"].is_null() {
            obj["domain_resolver"] = "probe-dns".into();
        } else if !source["domain_resolver"].is_null() {
            let r = &source["domain_resolver"];
            let key = r.as_str().or_else(|| r["server"].as_str()).unwrap_or(BOOT);
            if key == BOOT {
                obj["domain_resolver"] = "probe-dns".into()
            } else {
                obj["domain_resolver"] = key.into();
                pending = Some(Task::Dns(key))
            }
        }
        tasks.push(Task::Emit(is_dns, obj));
        if let Some(t) = pending {
            tasks.push(t)
        }
        if !is_dns {
            for m in source.items("outbounds").iter().rev() {
                tasks.push(Task::Outbound(m.as_str()?))
            }
        }
        if let Some(detour) = source["detour"].as_str() {
            tasks.push(Task::Outbound(detour))
        }
    }
    if !seen.contains(&(false, "direct-out")) {
        out.push(json!({"type":"direct","tag":"direct-out"}))
    }
    let mark = doc["route"]["default_mark"]
        .as_u64()
        .filter(|m| *m != 0)
        .unwrap_or(0x08000000);
    Some(
        json!({"log":{"disabled":true},"dns":{"servers":servers,"final":"probe-dns","strategy":"ipv4_only"},
        "inbounds":[{"type":"socks","tag":"probe-direct","listen":"127.0.0.1","listen_port":4590},
        {"type":"socks","tag":"probe-proxy","listen":"127.0.0.1","listen_port":4591}],
        "outbounds":out,"route":{"default_mark":mark,"default_domain_resolver":"probe-dns","final":"direct-out",
        "rules":[{"inbound":"probe-direct","action":"route","outbound":"direct-out"},
        {"inbound":"probe-proxy","action":"route","outbound":target}]}}),
    )
}
