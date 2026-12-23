//! Per-device accounting in its own nft table. Changes to Prokop's main
//! rules should not reset counters or the monotonic start of the period.
use super::*;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    net::IpAddr,
};
mod counters;
use counters::Listing;

const TABLE: &str = "ProkopTraffic";
const SETS: [(&str, u8, usize); 4] = [
    ("tx4", 4, 1024),
    ("rx4", 4, 1024),
    ("tx6", 6, 4096),
    ("rx6", 6, 4096),
];
fn state() -> PathBuf {
    state_dir().join("traffic.json")
}
fn activity() -> PathBuf {
    state_dir().join("traffic-activity.json")
}
fn boot_time() -> Option<u64> {
    let raw = read(env_or("PROKOP_PROC_UPTIME", "/proc/uptime"));
    decimal(raw.split(['.', ' ']).next()?)
}
fn present(table: &str) -> bool {
    quiet("nft", &["list", "table", "inet", table])
}
fn live() -> bool {
    present(&env_or("NFT_TABLE_NAME", "ProkopTable"))
}
fn apply(script: &str) -> bool {
    let Ok(file) = Temp::new() else { return false };
    checked_file(&file.0, script).is_ok() && quiet("nft", &["-f", &file.0])
}
fn interfaces(s: &Value, explicit: &[&str]) -> Vec<String> {
    let mut names = Vec::new();
    let raw = s.s("source_network_interfaces");
    let mut insert = |name: &str| {
        if nft::valid_iface(name) && !names.iter().any(|n| n == name) {
            names.push(name.to_string())
        }
    };
    if !explicit.is_empty() {
        for name in explicit {
            insert(name)
        }
    } else if s["source_network_interfaces"].is_array() {
        for name in s.items("source_network_interfaces") {
            insert(text(name).trim())
        }
    } else if raw.is_empty() {
        insert("br-lan")
    } else {
        for name in raw.split_ascii_whitespace() {
            insert(name)
        }
    }
    names
}
fn batch(names: &[String]) -> String {
    use std::fmt::Write;
    let mut script =
        format!("add table inet {TABLE}\ndelete table inet {TABLE}\nadd table inet {TABLE}\n");
    for (name, family, size) in SETS {
        let _=writeln!(script,"add set inet {TABLE} {name} {{ type ipv{family}_addr; size {size}; flags dynamic; counter; }}");
    }
    script.push_str("add chain inet ProkopTraffic ingress { type filter hook prerouting priority -310; policy accept; }\n\
        add chain inet ProkopTraffic egress { type filter hook postrouting priority 110; policy accept; }\n");
    if !names.is_empty() {
        let names = names
            .iter()
            .map(|n| format!("\"{n}\""))
            .collect::<Vec<_>>()
            .join(", ");
        script.push_str(&format!("add set inet {TABLE} ifaces {{ type ifname; flags interval; auto-merge; }}\n\
            add element inet {TABLE} ifaces {{ {names} }}\n\
            add rule inet {TABLE} ingress iifname @ifaces fib saddr type != local fib saddr . iif oif exists add @tx4 {{ ip saddr }}\n\
            add rule inet {TABLE} ingress iifname @ifaces fib saddr type != local fib saddr . iif oif exists add @tx6 {{ ip6 saddr }}\n\
            add rule inet {TABLE} egress oifname @ifaces add @rx4 {{ ip daddr }}\n\
            add rule inet {TABLE} egress oifname @ifaces add @rx6 {{ ip6 daddr }}\n"));
    }
    script
}
fn remove() -> u8 {
    if present(TABLE) && !quiet("nft", &["delete", "table", "inet", TABLE]) {
        return 1;
    }
    remove_file(state());
    remove_file(activity());
    0
}
fn sync(enabled: bool, names: &[String]) -> u8 {
    if !enabled || !live() || names.is_empty() {
        return remove();
    }
    let spec = batch(names);
    if read_json(state())["spec"] == spec && present(TABLE) {
        return 0;
    }
    if !apply(&spec) {
        remove();
        log("warn","Device traffic accounting could not be set up; Monitoring shows no per-device counters");
        return 1;
    }
    remove_file(activity());
    if private_json(
        state(),
        &json!({"since":now().as_secs(),"since_uptime":boot_time(),"spec":spec}),
    )
    .is_err()
    {
        log(
            "warn",
            "Device traffic accounting runs, but the time it started could not be saved",
        )
    }
    0
}
fn expire(time: Option<u64>) -> u8 {
    let Some(now) = time.or_else(boot_time) else {
        return 0;
    };
    let s = read_json(state());
    if !s.is_object() || !present(TABLE) {
        return 0;
    }
    let Some(list) = Listing::read() else {
        return 1;
    };
    let generation = format!("{}:{}", s.number("since", 0), s.number("since_uptime", 0));
    let previous = read_json(activity());
    let same = previous["generation"] == generation;
    let mut elements = BTreeMap::new();
    let mut idle = vec![];
    list.each(|set, _, item| {
        let key = format!("{set} {}", item.address);
        let last = &previous["elements"][&key];
        let active = last
            .get(1)
            .and_then(Value::as_u64)
            .filter(|&v| same && v <= now && last[0] == item.packets)
            .unwrap_or(now);
        if now - active >= 7 * 86400 {
            idle.push(format!(
                "delete element inet {TABLE} {set} {{ {} }}\n",
                item.address
            ))
        } else {
            elements.insert(key, [item.packets, active]);
        }
    });
    let deleted = if idle.is_empty() || apply(&idle.concat()) {
        idle.len()
    } else {
        // A disappeared address invalidates a whole nft transaction.
        idle.iter().filter(|line| apply(line)).count()
    };
    if private_json(
        activity(),
        &json!({"generation":generation,"elements":elements}),
    )
    .is_err()
    {
        log(
            "warn",
            "Device traffic accounting could not save when its counters last moved",
        )
    }
    println!("{deleted}");
    0
}
fn offload() -> &'static str {
    let data = parsed(&output("nft", &["-j", "list", "flowtables"]));
    let Some(items) = data["nftables"].as_array() else {
        return "unknown";
    };
    let mut found = "none";
    for table in items
        .iter()
        .map(|v| &v["flowtable"])
        .filter(|v| v.is_object())
    {
        if table["flags"] == "offload" || table.items("flags").iter().any(|v| v == "offload") {
            return "hardware";
        }
        found = "software"
    }
    found
}
fn get(enabled: bool, names: &[String]) -> Value {
    let now = now().as_secs();
    let mut answer = json!({"state":"ok","since":null,"now":now,"offload":"unknown","interfaces":names,"devices":[],"total_devices":0,"truncated":false,"full":[]});
    if !present(TABLE) {
        answer["state"] = if !enabled {
            "disabled"
        } else if !live() {
            "stopped"
        } else {
            "unavailable"
        }
        .into();
        return answer;
    }
    let Some(list) = Listing::read() else {
        answer["state"] = "unavailable".into();
        return answer;
    };
    let s = read_json(state());
    if let Some(start) = s["since"].as_u64().filter(|&v| v > 0) {
        let corrected = s["since_uptime"]
            .as_u64()
            .and_then(|u| boot_time()?.checked_sub(u))
            .and_then(|age| now.checked_sub(age));
        answer["since"] = corrected
            .filter(|&v| v.abs_diff(start) > 120)
            .unwrap_or(start)
            .into()
    }
    answer["offload"] = offload().into();
    list.report(&mut answer);
    answer
}
pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let op = arg(args, 0);
    if op == "expire" {
        return Ok(expire(decimal(arg(args, 1))));
    }
    if op == "remove" {
        return Ok(remove());
    }
    let explicit = if op == "batch" { &args[1..] } else { &[] };
    let s = if explicit.is_empty() {
        router.settings()?
    } else {
        Value::Null
    };
    let names = interfaces(&s, explicit);
    let enabled = s.s("device_traffic").trim() != "0";
    match op {
        "" | "get" => println!("{}", json_text(&get(enabled, &names))),
        "batch" => print!("{}", batch(&names)),
        "sync" => return Ok(sync(enabled, &names)),
        _ => return Ok(1),
    }
    Ok(0)
}
