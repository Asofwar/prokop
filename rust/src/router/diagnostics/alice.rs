//! Device policy inventory. A WireGuard peer may represent a whole
//! network. Never include peer keys, endpoint addresses or raw dumps.
use super::*;
use network::{mac, Network};
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
};
fn matches(pattern: &str, name: &str) -> bool {
    pattern
        .strip_suffix('*')
        .map_or(pattern == name, |v| name.starts_with(v))
}
fn listed(patterns: &[String], name: &str) -> bool {
    patterns.iter().any(|p| matches(p, name))
}
fn warning(warnings: &mut Vec<Value>, code: &str, value: &str) {
    warnings.push(json!({"code":code,"value":value}))
}
#[derive(Default)]
struct Leases {
    by_ip: HashMap<String, String>,
    by_mac: HashMap<String, String>,
}
fn leases(raw: Option<&str>, warnings: &mut Vec<Value>) -> Leases {
    let mut result = Leases::default();
    let Some(data) = raw else {
        warning(warnings, "dhcp_source_unavailable", "");
        return result;
    };
    let mut bad = false;
    for line in data.lines().filter(|s| !s.trim().is_empty()) {
        let parts = line.split_whitespace().collect::<Vec<_>>();
        if parts.len() < 4 || parts[2].parse::<IpAddr>().is_err() {
            bad = true;
            continue;
        }
        if parts[3] == "*" {
            continue;
        }
        result.by_ip.insert(parts[2].into(), parts[3].into());
        if let Some(addr) = mac(parts[1]) {
            result.by_mac.insert(addr, parts[3].into());
        }
    }
    if bad {
        warning(warnings, "dhcp_source_partial", "")
    }
    result
}
struct Policy {
    allow: bool,
    interfaces: Vec<String>,
    sources: Vec<String>,
    macs: Vec<String>,
    ips: Vec<(String, Network)>,
}
impl Policy {
    fn load(s: &Value, warnings: &mut Vec<Value>) -> Self {
        let mut sources = s.list("source_network_interfaces");
        if sources.is_empty() {
            sources.push("br-lan".into())
        }
        let list = |key: &str| {
            s.list(key)
                .iter()
                .map(|v| v.trim())
                .filter(|v| !v.is_empty())
                .map(String::from)
                .collect::<Vec<_>>()
        };
        let interfaces = list("alice_interfaces");
        for name in &interfaces {
            if !sources.iter().any(|s| matches(s, name) || matches(name, s)) {
                warning(warnings, "interface_not_captured", name)
            }
        }
        let allow = s["alice_list_mode"] != "deny";
        let macs = list("alice_macs")
            .iter()
            .filter_map(|v| mac(v))
            .collect::<Vec<_>>();
        let ips = list("alice_ips")
            .into_iter()
            .filter_map(|name| Network::parse(&name).map(|net| (name, net)))
            .collect::<Vec<_>>();
        if allow && ips.is_empty() && macs.is_empty() && interfaces.is_empty() {
            warning(warnings, "empty_allow_list", "")
        }
        Self {
            allow,
            interfaces,
            sources,
            macs,
            ips,
        }
    }
    fn classify(&self, device: &mut Value) {
        let iface = device.s("interface");
        let addr = device.s("mac");
        let mut matched = self
            .interfaces
            .iter()
            .find(|v| matches(v, &iface))
            .map(|v| format!("interface:{v}"))
            .or_else(|| self.macs.contains(&addr).then(|| format!("mac:{addr}")));
        let mut unmatched = false;
        if matched.is_none() {
            for ip in device.items("ips") {
                let Some(peer) = ip.as_str().and_then(Network::parse) else {
                    continue;
                };
                let (entry, full) = peer.coverage(&self.ips);
                unmatched |= !full;
                if matched.is_none() {
                    matched = entry.map(|v| format!("ip:{v}"))
                }
            }
        }
        let status = if !listed(&self.sources, &iface) {
            "not_captured"
        } else if matched.is_some() && unmatched {
            "mixed"
        } else if matched.is_some() == self.allow {
            "prokop"
        } else {
            "direct"
        };
        device["matched_by"] = matched.into();
        device["status"] = status.into()
    }
    fn lan(&self, neigh: &Value, leases: &Leases, warnings: &mut Vec<Value>) -> Vec<Value> {
        let Some(entries) = neigh.as_array() else {
            warning(warnings, "neighbor_source_unavailable", "");
            return vec![];
        };
        let mut bad = false;
        let mut result = Vec::new();
        let mut index = HashMap::new();
        for entry in entries {
            let dst = entry.s("dst");
            let dev = entry.s("dev");
            let (Ok(ip), Some(states)) = (dst.parse::<IpAddr>(), entry["state"].as_array()) else {
                bad = true;
                continue;
            };
            if dev.is_empty() {
                bad = true;
                continue;
            }
            let raw = entry.s("lladdr");
            if raw.is_empty() {
                continue;
            }
            let Some(addr) = mac(&raw) else {
                bad = true;
                continue;
            };
            let online = states.iter().any(|s| {
                matches!(
                    s.as_str(),
                    Some("REACHABLE" | "PROBE" | "DELAY" | "PERMANENT")
                )
            });
            if !online && !states.iter().any(|s| s == "STALE" || s == "NOARP") {
                continue;
            }
            if !listed(&self.sources, &dev) && !listed(&self.interfaces, &dev) {
                continue;
            }
            let key=index.entry((dev.clone(),addr.clone())).or_insert_with(||{
                let name=leases.by_mac.get(&addr).cloned().unwrap_or_default();
                result.push(json!({"kind":"lan","name":name,"mac":addr,"interface":dev,"ips":[],"online":false,"last_handshake":null}));
                result.len()-1
            });
            let device = &mut result[*key];
            if online {
                device["online"] = true.into()
            }
            if !matches!(ip,IpAddr::V6(v) if v.is_unicast_link_local())
                && !device.items("ips").iter().any(|v| v == &dst)
            {
                array(&mut device["ips"]).push(dst.clone().into())
            }
            if device["name"] == "" {
                if let Some(name) = leases.by_ip.get(&dst) {
                    device["name"] = name.as_str().into()
                }
            }
        }
        if bad {
            warning(warnings, "neighbor_source_partial", "")
        }
        result.retain(|v| !v.items("ips").is_empty());
        result
    }
}
fn peers(
    dump: Option<&str>,
    sections: &[Value],
    now: u64,
    devices: &mut Vec<Value>,
    warnings: &mut Vec<Value>,
) {
    let Some(raw) = dump else {
        warning(warnings, "wireguard_source_unavailable", "");
        return;
    };
    let names = sections
        .iter()
        .filter_map(|s| {
            let key = s["public_key"].as_str()?;
            let name = s["description"].as_str()?;
            (!key.is_empty() && !name.is_empty()).then_some((key, name))
        })
        .collect::<HashMap<_, _>>();
    let mut bad = false;
    let mut seen = HashSet::new();
    for line in raw.lines().filter(|s| !s.trim().is_empty()) {
        let f = line.trim().split('\t').collect::<Vec<_>>();
        if f.len() >= 5 && decimal(f[3]).is_some() {
            continue;
        }
        if f.len() < 9 {
            bad = true;
            continue;
        }
        let Some(handshake) = decimal(f[5]) else {
            bad = true;
            continue;
        };
        let mut ips = vec![];
        let mut upstream = false;
        for entry in f[4]
            .split(',')
            .map(str::trim)
            .filter(|s| !matches!(*s, "" | "(none)"))
        {
            let Some(net) = Network::parse(entry) else {
                bad = true;
                continue;
            };
            if net.prefix == 0 {
                upstream = true
            }
            ips.push(
                entry
                    .strip_suffix(if net.six { "/128" } else { "/32" })
                    .unwrap_or(entry),
            );
        }
        if upstream || ips.is_empty() || !seen.insert((f[0], f[1])) {
            continue;
        }
        let name = names.get(f[1]).copied().unwrap_or_default();
        devices.push(json!({"kind":"wireguard","name":name,"mac":"","interface":f[0],"ips":ips,
            "online":handshake>0&&now.saturating_sub(handshake)<=180,"last_handshake":(handshake>0).then_some(handshake)}));
    }
    if bad {
        warning(warnings, "wireguard_source_partial", "")
    }
}
fn report(data: &Value) -> Value {
    let s = &data["settings"];
    if !s.on("alice_mode_enabled") {
        return json!({"enabled":false});
    }
    let mut warnings = vec![];
    let policy = Policy::load(s, &mut warnings);
    let t = data["now"]
        .as_u64()
        .filter(|v| *v > 0)
        .unwrap_or_else(|| now().as_secs());
    let source = |name: &str, raw: &str| {
        let r = &data[name];
        if r.is_object() {
            r["output"].as_str().filter(|_| r["ok"] == true)
        } else {
            data[raw].as_str()
        }
    };
    let dhcp = leases(source("lease_result", "leases"), &mut warnings);
    let nr = &data["neighbor_result"];
    let input;
    let neigh = if !nr.is_object() {
        &data["neigh"]
    } else if nr["ok"] != true {
        &Value::Null
    } else if let Some(raw) = nr["output"].as_str() {
        input = parsed(raw);
        &input
    } else {
        &nr["entries"]
    };
    let mut devices = policy.lan(neigh, &dhcp, &mut warnings);
    peers(
        source("wireguard_result", "wg_dump"),
        data.items("wireguard_peers"),
        t,
        &mut devices,
        &mut warnings,
    );
    for d in &mut devices {
        policy.classify(d)
    }
    json!({"enabled":true,"dashboard_visible":s.flag("alice_dashboard_enabled",true),"list_mode":if policy.allow{"allow"}else{"deny"},
        "source_interfaces":policy.sources,"devices":devices,"warnings":warnings,"generated_at":t})
}
fn runtime(router: &Router) -> Result<Value> {
    let settings = router.settings()?;
    if !settings.on("alice_mode_enabled") {
        return Ok(Value::Null);
    }
    let neigh = parsed(&output(ip_command::read_only(), &["-j", "neigh", "show"]));
    let leases = fs::read_to_string(env_or("PROKOP_DHCP_LEASES_FILE", "/tmp/dhcp.leases")).ok();
    let mut dumps = Vec::new();
    let mut sections = Vec::new();
    let mut cursor = router.cursor()?;
    let mut seen = HashSet::new();
    for (bin, kind) in [("wg", "wireguard"), ("awg", "amneziawg")] {
        if let Some(dump) = capture(&mut command(bin, &["show", "all", "dump"])) {
            for dev in dump.lines().filter_map(|s| s.split_once('\t').map(|v| v.0)) {
                if !nft::valid_iface(dev) || !seen.insert((kind, dev.to_owned())) {
                    continue;
                }
                let items = cursor.ask(json!([
                    "section_objects",
                    "network",
                    format!("{kind}_{dev}")
                ]))?;
                sections.extend(values(&items).iter().cloned())
            }
            dumps.push(dump)
        }
    }
    Ok(
        json!({"settings":settings,"neigh":neigh,"leases":leases,"wg_dump":(!dumps.is_empty()).then(||dumps.join("\n")),"wireguard_peers":sections}),
    )
}
pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let data = match arg(args, 0) {
        "get-alice-devices" => runtime(router)?,
        "get-alice-devices-fixture" => read_json(arg(args, 1)),
        _ => return Ok(1),
    };
    println!("{}", json_text(&report(&data)));
    Ok(0)
}
