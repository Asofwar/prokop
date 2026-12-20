use super::*;
use std::io::{BufRead, BufReader};
fn store(v: &mut Value, key: &str, obj: &Value) -> Option<()> {
    if !v[key].is_null() {
        return None;
    }
    v[key] = json!({"packets":obj["packets"].as_u64()?,"bytes":obj["bytes"].as_u64().unwrap_or_default()});
    Some(())
}
pub(super) fn layout(plain: usize, slices: usize) -> bool {
    (plain == 1 && slices == 0) || (plain == 0 && slices > 0)
}
pub(super) fn counters() -> Option<Value> {
    let entries = table(TABLE)?;
    let mut result = json!({});
    let (mut named, mut maps, mut slices, mut plain) = (0, 0, 0, 0);
    for e in entries {
        let obj = &e["counter"];
        if obj["table"] == TABLE {
            let id = obj["name"]
                .as_str()?
                .strip_prefix("synack_")
                .filter(|s| !s.is_empty())?;
            store(&mut result, &format!("synack:{id}"), obj)?;
            named += 1;
        }
        let r = &e["rule"];
        if r["table"] != TABLE {
            continue;
        }
        let comment = r["comment"].as_str().unwrap_or("");
        for expr in r.items("expr") {
            let c = &expr["counter"];
            if !c.is_object() {
                continue;
            }
            if !c["map"].is_null() {
                if comment != "synack" {
                    return None;
                }
                maps += 1;
                continue;
            }
            store(&mut result, comment, c)?;
            if render::kind(comment).is_some() {
                if comment.contains(':') {
                    slices += 1;
                } else {
                    plain += 1;
                }
            }
        }
    }
    for k in ["probe_mark", "reinjected", "reinjected_bare", "unexpected"] {
        result.get(k)?;
    }
    if (named > 0 || maps > 0) && !(named > 0 && maps == 1 && plain == 0) {
        return None;
    }
    layout(plain, slices).then_some(result)
}
pub(super) fn packets(v: &Value, key: &str) -> Step<u64> {
    v[key]["packets"].as_u64().ok_or("counters_unavailable")
}
pub(super) fn delta(before: &Value, after: &Value, key: &str) -> Step<u64> {
    packets(after, key)?
        .checked_sub(packets(before, key)?)
        .ok_or("counters_unavailable")
}
pub(super) fn queued(before: &Value, after: &Value) -> Option<u64> {
    if before["portid"] != after["portid"] {
        return None;
    }
    after["id_sequence"]
        .as_u64()?
        .checked_sub(before["id_sequence"].as_u64()?)
}
fn remotes(ip: &str) -> Vec<String> {
    let Ok(v) = ip.parse::<std::net::Ipv4Addr>() else {
        return vec![];
    };
    let big = u32::from(v);
    let little = big.swap_bytes();
    vec![
        format!("{big:08X}"),
        format!("{little:08X}"),
        format!("0000000000000000FFFF0000{little:08X}"),
        format!("00000000000000000000FFFF{big:08X}"),
    ]
}
#[derive(Default)]
pub(in crate::router::autotune) struct Sockets {
    pub total: u64,
    pub active: u64,
}
impl Trial<'_> {
    pub(in crate::router::autotune) fn sockets(&self, ip: &str) -> Sockets {
        let mut found = Sockets::default();
        let addresses = remotes(ip);
        for name in ["tcp", "tcp6"] {
            let Ok(file) = fs::File::open(self.net.join(name)) else {
                continue;
            };
            let mut data = BufReader::new(file);
            let mut line = String::new();
            loop {
                line.clear();
                if !matches!(data.read_line(&mut line),Ok(n) if n>0) {
                    break;
                }
                let mut fields = line.split_ascii_whitespace().skip(1);
                let (Some(local), Some(remote), Some(state)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    continue;
                };
                if !local
                    .split_once(':')
                    .and_then(|(_, s)| u64::from_str_radix(s, 16).ok())
                    .is_some_and(|p| (FIRST..=LAST).contains(&p))
                {
                    continue;
                }
                if !ip.is_empty()
                    && !remote.split_once(':').is_some_and(|(a, p)| {
                        u16::from_str_radix(p, 16) == Ok(443)
                            && addresses.iter().any(|s| s.eq_ignore_ascii_case(a))
                    })
                {
                    continue;
                }
                found.total += 1;
                if state != "06" {
                    found.active += 1;
                }
            }
        }
        found
    }
    pub(super) fn queues(&self) -> Vec<Value> {
        let data = read(env_or(
            "PROKOP_AUTOTUNE_PROC_QUEUE",
            "/proc/net/netfilter/nfnetlink_queue",
        ));
        data.lines().filter_map(|line|{
            let f=line.split_ascii_whitespace().take(8).collect::<Vec<_>>();
            if f.len()<8{return None;}
            Some(json!({"queue":decimal(f[0])?,"portid":f[1],"total":decimal(f[2])?,
                "dropped":decimal(f[5])?,"user_dropped":decimal(f[6])?,"id_sequence":decimal(f[7])?}))
        }).collect()
    }
    pub(super) fn run_queues(&self) -> Vec<Value> {
        self.queues()
            .into_iter()
            .filter(|q| self.in_range(q["queue"].as_u64().unwrap_or_default()))
            .collect()
    }
    pub(in crate::router::autotune) fn listener(&self, queue: u64) -> Value {
        self.queues()
            .into_iter()
            .find(|q| q["queue"] == queue)
            .unwrap_or_default()
    }
    pub(super) fn quiet_queues(&self) -> Value {
        let timeout = number_env("PROKOP_AUTOTUNE_QUIET_TIMEOUT", 2);
        let mut waited = 0;
        loop {
            let pending: u64 = self
                .queues()
                .iter()
                .filter(|q| !self.in_range(q.number("queue", 0) as u64))
                .map(|q| q.number("total", 0) as u64)
                .sum();
            if pending == 0 || waited >= timeout {
                return json!({"quiet":pending==0,"waited_s":waited,"pending":pending});
            }
            pause();
            waited += 1;
        }
    }
    pub(super) fn available(&self, wait: bool) -> Step {
        if !self.run_queues().is_empty() {
            return Err("queue_in_use");
        }
        let rules =
            capture(&mut command("nft", &["list", "ruleset"])).ok_or("ruleset_unavailable")?;
        let pattern =
            regex_lite::Regex::new(r"\bqueue(?: flags [a-z,]+)? (?:to|num) ([0-9]+)(?:-([0-9]+))?")
                .map_err(|_| "ruleset_unavailable")?;
        for hit in pattern.captures_iter(&rules) {
            let first = decimal(&hit[1]).ok_or("queue_referenced")?;
            let last = hit
                .get(2)
                .and_then(|m| decimal(m.as_str()))
                .unwrap_or(first);
            if first < self.queue + COUNT && last >= self.queue {
                return Err("queue_referenced");
            }
        }
        let range = read(env_or(
            "PROKOP_AUTOTUNE_PORT_RANGE_FILE",
            "/proc/sys/net/ipv4/ip_local_port_range",
        ));
        let mut fields = range.split_ascii_whitespace();
        let (Some(first), Some(last), None) = (
            fields.next().and_then(decimal),
            fields.next().and_then(decimal),
            fields.next(),
        ) else {
            return Err("port_range_unknown");
        };
        if first > last {
            return Err("port_range_unknown");
        }
        if first <= LAST && last >= FIRST {
            return Err("port_range_overlaps_ephemeral");
        }
        let timeout = number_env("PROKOP_AUTOTUNE_PORT_WAIT", 65);
        for waited in 0..=timeout {
            let sockets = self.sockets("");
            if sockets.active > 0 {
                return Err("port_range_in_use");
            }
            if !wait || sockets.total == 0 || waited >= timeout {
                break;
            }
            self.checkpoint()?;
            if waited == 0 {
                progress("preparing", json!({"waiting":"ports"}));
            }
            pause();
        }
        Ok(())
    }
}
