//! Delivery from single CDN hosts to one device (#40), observe mode only.
//! What the device downloads can only ask for a check: a player loads in
//! portions, so a pause or a low average proves nothing about a path. The
//! verdict comes from the node probe, which fetches the same byte range
//! through the node in use and its allowed reserves. No selector is switched
//! here and no node is penalized.
use super::*;
use crate::router::process::stat_field;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    time::{Duration, Instant},
};

/// Bytes in a window below which the transfer pauses (keep-alives).
const PAUSE: u64 = 16 << 10;
/// Full windows that a speed needs, without the first and the last one.
const STEADY: usize = 3;
/// Windows after which a transfer that goes on counts as one more.
const LONG: usize = 15;
/// Slow transfers in a row that ask for a check, and the longest gap.
const SLOW: u32 = 3;
const GAP: u64 = 900;
const ROUNDS: usize = 3;
const FASTER: f64 = 1.5;
const MIN_OBJECT: u64 = 256 << 10;
const MAX_TIME: u64 = 10;
const COOLDOWN: u64 = 1800;
/// After 403 and 429: the host asks to be left alone.
const REFUSED: u64 = 6 * 3600;
const DAY: u64 = 86400;
const DAY_BYTES: u64 = 200 << 20;

type Key = (String, String);

struct Watch {
    name: String,
    selector: String,
    device: String,
    host: String,
    path: String,
    speed: String,
    reserves: Vec<String>,
}
impl Watch {
    fn new(s: &Value) -> Option<Self> {
        if !s.flag("enabled", true)
            || s["action"] != "connection"
            || !s.on("node_probe")
            || !s.on("delivery_watch")
        {
            return None;
        }
        let name = s.s(".name");
        Some(Self {
            selector: out_tag(&name),
            name,
            device: s.s("delivery_device").trim().to_ascii_lowercase(),
            host: s.s("delivery_host").trim().to_ascii_lowercase(),
            path: s.s("delivery_path").trim().into(),
            speed: s.opt("delivery_min_mbps", "5"),
            // Server names contain spaces.
            reserves: entries(&s["delivery_reserves"]),
        })
    }
    /// Mbit/s below which a transfer is slow.
    fn limit(&self) -> f64 {
        probe::bounded(&self.speed, 5, 1, 50).unwrap_or_default() as f64
    }
    fn problem(&self) -> &'static str {
        if self.device.parse::<std::net::IpAddr>().is_err() {
            "invalid_device"
        } else if !connectivity::valid_domain(self.host.strip_prefix("*.").unwrap_or(&self.host)) {
            "invalid_host"
        } else if !self.path.is_empty() && !public_path(&self.path) {
            "invalid_path"
        } else if self.limit() == 0. {
            "invalid_speed"
        } else {
            ""
        }
    }
    /// What was seen under other settings does not count.
    fn key(&self) -> String {
        json_text(&json!([
            self.device,
            self.host,
            self.path,
            self.speed,
            self.reserves
        ]))
    }
    /// Two seconds at the threshold.
    fn range(&self) -> u64 {
        ((self.limit() * 250_000.) as u64).clamp(1 << 20, 4 << 20)
    }
    /// The exact host and the exit node of a connection of the device that
    /// went through this rule.
    fn matches(&self, connection: &Value) -> Option<Key> {
        let meta = &connection["metadata"];
        let mut host = meta.s("sniffHost");
        if host.is_empty() {
            host = meta.s("host")
        }
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let chains = connection.items("chains");
        let covered = match self.host.strip_prefix('*') {
            Some(suffix) => host.len() > suffix.len() && host.ends_with(suffix),
            None => host == self.host,
        };
        (covered
            && connectivity::valid_domain(&host)
            && meta.s("sourceIP").eq_ignore_ascii_case(&self.device)
            && chains.len() > 1
            && chains.iter().any(|tag| *tag == self.selector))
        .then(|| (host, text(&chains[0])))
    }
}
/// The signed links of a player carry an address, a lifetime and a video id,
/// in the path form too. They belong to one exit and are never replayed.
fn public_path(path: &str) -> bool {
    autotune::public_path(path) && !path.starts_with("/videoplayback")
}
fn watches(router: &Router) -> Result<Vec<(Watch, Value)>> {
    Ok(router
        .cursor()?
        .rows(&uci::package(), Some("section"))
        .into_iter()
        .filter_map(|s| Some((Watch::new(&s)?, s)))
        .collect())
}

fn round(n: f64) -> f64 {
    (n * 100.).round() / 100.
}
fn mbps(bytes: u64, seconds: f64) -> f64 {
    round(bytes as f64 * 8. / 1e6 / seconds.max(0.001))
}
fn median(rates: &[f64]) -> Option<f64> {
    let mut rates = rates.to_vec();
    rates.sort_by(f64::total_cmp);
    let half = rates.len() / 2;
    match rates.len() {
        0 => None,
        n if n % 2 == 1 => Some(rates[half]),
        _ => Some(round((rates[half - 1] + rates[half]) / 2.)),
    }
}
/// Speed inside one transfer, or None when it was too short to tell. The
/// first and the last window hold a part of the transfer only.
fn speed(windows: &[(u64, f64)]) -> Option<f64> {
    let inner = windows.get(1..windows.len().saturating_sub(1))?;
    let seconds = inner.iter().map(|w| w.1).sum();
    (inner.len() >= STEADY).then(|| mbps(inner.iter().map(|w| w.0).sum(), seconds))
}

#[derive(Default, Serialize, Deserialize)]
struct Row {
    host: String,
    node: String,
    at: u64,
    bytes: u64,
    /// The latest measured transfers, Mbit/s.
    rates: Vec<f64>,
    measured: u64,
    /// Slow ones in a row.
    slow: u32,
    /// Transfers too short to measure.
    short: u64,
}
#[derive(Default, Serialize, Deserialize)]
struct Path {
    node: String,
    rates: Vec<f64>,
    reason: String,
}
#[derive(Default, Serialize, Deserialize)]
struct Report {
    host: String,
    at: u64,
    result: String,
    reason: String,
    http: String,
    /// The faster reserve.
    reserve: String,
    /// The node in use comes first.
    paths: Vec<Path>,
    /// Uptime before which the host is not asked again.
    next: u64,
}
#[derive(Default, Serialize, Deserialize)]
struct Rule {
    key: String,
    observed: Vec<Row>,
    checks: Vec<Report>,
    day: u64,
    spent: u64,
}
type State = BTreeMap<String, Rule>;

fn file() -> PathBuf {
    state_dir().join("delivery.json")
}
fn load() -> State {
    serde_json::from_value(bounded_json(file(), 1 << 20)).unwrap_or_default()
}
fn save(state: &State) {
    let _ = private_json(file(), &json!(state));
}
/// Drops the oldest entries over the limit.
fn trim<T>(list: &mut Vec<T>, limit: usize, at: impl Fn(&T) -> u64) {
    while list.len() > limit {
        let oldest = (0..list.len()).min_by_key(|i| at(&list[*i]));
        list.remove(oldest.unwrap_or_default());
    }
}

impl Rule {
    fn row(&mut self, (host, node): &Key, at: u64) -> &mut Row {
        let found = self
            .observed
            .iter()
            .position(|r| r.host == *host && r.node == *node);
        let index = found.unwrap_or_else(|| {
            trim(&mut self.observed, 19, |r| r.at);
            self.observed.push(Row {
                host: host.clone(),
                node: node.clone(),
                ..Row::default()
            });
            self.observed.len() - 1
        });
        let row = &mut self.observed[index];
        row.at = at;
        row
    }
    /// A host with repeated drops just now that may be asked again.
    fn due(&self, at: u64, uptime: u64) -> Option<Key> {
        self.observed
            .iter()
            .find(|r| {
                r.slow >= SLOW
                    && at.saturating_sub(r.measured) < 60
                    && !self
                        .checks
                        .iter()
                        .any(|c| c.host == r.host && c.next > uptime)
            })
            .map(|r| (r.host.clone(), r.node.clone()))
    }
    fn report(&mut self, node: &str, report: Report) {
        for row in &mut self.observed {
            if row.host == report.host && row.node == node {
                row.slow = 0
            }
        }
        self.checks.retain(|c| c.host != report.host);
        self.checks.push(report);
        trim(&mut self.checks, 10, |c| c.at);
    }
}
impl Row {
    fn finish(&mut self, speed: Option<f64>, limit: f64, at: u64) {
        let Some(speed) = speed else {
            self.short += 1;
            return;
        };
        self.slow = match speed < limit {
            true if at.saturating_sub(self.measured) > GAP => 1,
            true => self.slow + 1,
            false => 0,
        };
        self.measured = at;
        self.rates.push(speed);
        if self.rates.len() > 10 {
            self.rates.remove(0);
        }
    }
}

/// Counters of the open connections between two samples.
#[derive(Default)]
struct Meter {
    seen: HashMap<String, (Key, u64)>,
    runs: HashMap<Key, Vec<(u64, f64)>>,
}
impl Meter {
    /// `elapsed` is None after a gap: the counters are then a baseline only.
    /// Answers whether anything moved.
    fn sample(
        &mut self,
        watch: &Watch,
        connections: &[Value],
        elapsed: Option<f64>,
        rule: &mut Rule,
        at: u64,
    ) -> bool {
        let mut moved = false;
        let mut seen = HashMap::new();
        let mut windows: HashMap<Key, u64> = HashMap::new();
        for connection in connections {
            let Some(key) = watch.matches(connection) else {
                continue;
            };
            let id = connection.s("id");
            let total = connection["download"].as_u64().unwrap_or_default();
            let before = match self.seen.get(&id) {
                Some((_, bytes)) => *bytes,
                None => {
                    moved = true;
                    elapsed.map_or(total, |_| 0)
                }
            };
            *windows.entry(key.clone()).or_default() += total.saturating_sub(before);
            seen.insert(id, (key, total));
        }
        // The last bytes of a closed connection are unknown, so the window
        // in which it closed has no speed.
        let closed: HashSet<Key> = self
            .seen
            .drain()
            .filter(|(id, _)| !seen.contains_key(id))
            .map(|(_, (key, _))| key)
            .collect();
        self.seen = seen;
        for key in self.runs.keys() {
            windows.entry(key.clone()).or_default();
        }
        for (key, bytes) in windows {
            if bytes > 0 {
                moved = true;
                rule.row(&key, at).bytes += bytes;
            }
            let window = elapsed.filter(|_| bytes >= PAUSE && !closed.contains(&key));
            let run = self.runs.entry(key.clone()).or_default();
            run.extend(window.map(|seconds| (bytes, seconds)));
            if !run.is_empty() && (window.is_none() || run.len() >= LONG) {
                rule.row(&key, at).finish(speed(run), watch.limit(), at);
                let last = run.len() - usize::from(window.is_some());
                run.drain(..last);
            }
            if run.is_empty() {
                self.runs.remove(&key);
            }
        }
        moved
    }
}

/// Speed of one probe request, or why it says nothing about the path.
fn rate(answer: &Value) -> std::result::Result<f64, String> {
    let reason = answer.s("reason");
    match answer.s("http_code").as_str() {
        "403" | "429" => Err("refused".into()),
        // An answer cut by the time limit still has a speed.
        "206" if matches!(reason.as_str(), "" | "timeout") => {
            let seconds = |key: &str| answer[key].as_f64().unwrap_or_default();
            let bytes = answer["bytes"].as_u64().unwrap_or_default();
            Ok(mbps(bytes, seconds("seconds") - seconds("first_byte")))
        }
        "200" => Err("no_range".into()),
        "" | "000" | "206" if reason == "timeout" => Err("no_answer".into()),
        _ => Err(reason),
    }
}
/// The verdict of a series and the reserve it recommends.
fn verdict(paths: &[Path], limit: f64) -> (&'static str, &str) {
    let full = |p: &&Path| p.rates.len() == ROUNDS;
    let slow = |p: &Path| p.rates.iter().filter(|r| **r < limit).count();
    let Some(active) = paths.first().filter(full) else {
        return ("no_data", "");
    };
    if slow(active) == 0 {
        return ("not_confirmed", "");
    }
    let reserves: Vec<&Path> = paths[1..].iter().filter(full).collect();
    if reserves.is_empty() {
        return ("no_data", "");
    }
    if slow(active) < ROUNDS {
        return ("unstable", "");
    }
    let best = reserves
        .iter()
        .filter(|p| {
            median(&p.rates) >= Some(limit)
                && p.rates
                    .iter()
                    .zip(&active.rates)
                    .all(|(reserve, active)| *reserve >= active * FASTER)
        })
        .max_by(|a, b| median(&a.rates).partial_cmp(&median(&b.rates)).unwrap());
    match best {
        Some(path) => ("recommend", &path.node),
        None if reserves.iter().all(|p| slow(p) == ROUNDS) => ("all_slow", ""),
        None => ("unstable", ""),
    }
}
/// Asks every path for the same bytes, in another order each round. None
/// when Prokop stopped meanwhile.
fn series(
    watch: &Watch,
    host: &str,
    nodes: Vec<String>,
    alive: impl Fn() -> bool,
    mut ask: impl FnMut(&str, &Value) -> Value,
) -> Option<(Report, u64)> {
    let profile = json!({"url":format!("https://{host}{}",watch.path),"expect":"206",
        "min_bytes":MIN_OBJECT,"max_time":MAX_TIME,"stable":{"max_bytes":watch.range()}});
    let pause = number_env("PROKOP_DELIVERY_ROUND_PAUSE_MS", 20000);
    let mut report = Report {
        host: host.into(),
        ..Report::default()
    };
    report.paths.extend(nodes.into_iter().map(|node| Path {
        node,
        ..Path::default()
    }));
    let (mut spent, mut size) = (0, None);
    'series: for round in 0..ROUNDS {
        if round > 0 {
            std::thread::sleep(Duration::from_millis(pause));
        }
        for turn in 0..report.paths.len() {
            let index = (round + turn) % report.paths.len();
            let path = &mut report.paths[index];
            if !path.reason.is_empty() {
                continue;
            }
            if !alive() {
                return None;
            }
            let answer = ask(&path.node, &profile);
            let bytes = answer["bytes"].as_u64().unwrap_or_default();
            spent += bytes;
            let mut result = rate(&answer);
            if result.is_ok()
                && answer.s("reason").is_empty()
                && *size.get_or_insert(bytes) != bytes
            {
                result = Err("different_answer".into());
            }
            match result {
                Ok(speed) => path.rates.push(speed),
                Err(reason) => {
                    path.reason = reason;
                    if index == 0 || path.reason == "refused" {
                        report.reason = path.reason.clone();
                        report.http = answer.s("http_code");
                        break 'series;
                    }
                }
            }
        }
    }
    let (result, reserve) = verdict(&report.paths, watch.limit());
    report.reserve = reserve.into();
    report.result = result.into();
    if result == "no_data" && report.reason.is_empty() {
        report.reason = report.paths[1..]
            .iter()
            .map(|p| p.reason.clone())
            .find(|reason| !reason.is_empty())
            .unwrap_or_default();
    }
    Some((report, spent))
}
/// The allowed reserves that a person could choose in this rule now.
fn reserves(router: &Router, watch: &Watch, node: &str) -> Vec<String> {
    let names = names(&watch.name);
    let data = clash(router, &["get_proxies"]).unwrap_or_default();
    let selector = &data["proxies"][&watch.selector];
    watch
        .reserves
        .iter()
        .filter_map(|wanted| {
            names.as_object()?.iter().find_map(|(tag, name)| {
                (name == wanted && tag != node && lifecycle::selectable(selector, tag))
                    .then(|| tag.clone())
            })
        })
        .take(2)
        .collect()
}
fn names(section: &str) -> Value {
    section_caches()
        .find(|cache| cache["nodeProbe"]["section"] == section)
        .map(|mut cache| cache["outboundMetadata"]["names"].take())
        .unwrap_or_default()
}
fn examine(
    router: &Router,
    watch: &Watch,
    rule: &mut Rule,
    (host, node): &Key,
    alive: impl Fn() -> bool,
) {
    let mut nodes = vec![node.clone()];
    if !watch.path.is_empty() {
        nodes.extend(reserves(router, watch, node));
    }
    if uptime().saturating_sub(rule.day) >= DAY {
        rule.day = uptime();
        rule.spent = 0;
    }
    let refusal = if watch.path.is_empty() {
        "no_object"
    } else if nodes.len() < 2 {
        "no_reserve"
    } else if rule.spent + watch.range() * (ROUNDS * nodes.len()) as u64 > DAY_BYTES {
        "daily_limit"
    } else {
        ""
    };
    let mut report = Report {
        host: host.clone(),
        result: "no_data".into(),
        reason: refusal.into(),
        ..Report::default()
    };
    if refusal.is_empty() {
        let ask = |node: &str, profile: &Value| {
            node_probe::through(router, &watch.name, node, profile)
                .unwrap_or_else(|reason| json!({"reason":reason}))
        };
        let Some((done, spent)) = series(watch, host, nodes, alive, ask) else {
            return;
        };
        report = done;
        rule.spent += spent;
        report.next = uptime()
            + if report.reason == "refused" {
                REFUSED
            } else {
                COOLDOWN
            };
        // Never the path: only the host, the nodes and the numbers.
        let speeds: Vec<_> = report
            .paths
            .iter()
            .map(|p| match median(&p.rates) {
                Some(speed) => format!("{} {speed} Mbit/s", p.node),
                None => format!("{} not measured", p.node),
            })
            .collect();
        log(
            "info",
            &format!(
                "Delivery check of rule '{}', host {host}: {}{}{} ({})",
                watch.name,
                report.result,
                if report.reason.is_empty() { "" } else { ", " },
                report.reason,
                speeds.join(", ")
            ),
        );
    }
    report.at = now().as_secs();
    rule.report(node, report);
}

/// Runs as a child of the firewall watcher, which starts it again within 30
/// seconds after a restart of Prokop.
fn watch(router: &Router) -> Result<u8> {
    let pid = my_pid();
    let parent = stat_field(&pid, 1);
    let alive = || stat_field(&pid, 1) == parent && fw_watch::settled();
    let tick = Duration::from_millis(number_env("PROKOP_DELIVERY_TICK_MS", 2000));
    let mut state = load();
    let mut config = None;
    let mut rules: Vec<(Watch, Meter)> = vec![];
    let mut last: Option<Instant> = None;
    let mut still = 0;
    while alive() {
        let text = read(config_file());
        if config.as_ref() != Some(&text) {
            config = Some(text);
            rules = watches(router)?
                .into_iter()
                .filter(|(w, _)| w.problem().is_empty())
                .map(|(w, _)| (w, Meter::default()))
                .collect();
            for (watch, _) in &rules {
                let rule = state.entry(watch.name.clone()).or_default();
                if rule.key != watch.key() {
                    rule.key = watch.key();
                    rule.observed.clear();
                    rule.checks.clear();
                }
            }
            state.retain(|name, _| rules.iter().any(|(w, _)| w.name == *name));
            save(&state);
        }
        if rules.is_empty() {
            break;
        }
        let data = clash(router, &["get_connections"]).unwrap_or_default();
        let at = Instant::now();
        let elapsed = last
            .replace(at)
            .map(|t| at - t)
            .filter(|gap| *gap < tick * 3)
            .map(|gap| gap.as_secs_f64());
        let mut moved = false;
        let mut checked = false;
        for (watch, meter) in &mut rules {
            let rule = state.entry(watch.name.clone()).or_default();
            let at = now().as_secs();
            moved |= meter.sample(watch, data.items("connections"), elapsed, rule, at);
            if let Some(key) = rule.due(at, uptime()) {
                examine(router, watch, rule, &key, alive);
                checked = true;
            }
        }
        if checked {
            // Time went by without samples.
            last = None;
            rules.iter_mut().for_each(|(_, m)| *m = Meter::default());
        }
        if moved || checked {
            save(&state);
        }
        still = if moved { 0 } else { still + 1 };
        // A pause between two portions is short; after it look rarely.
        std::thread::sleep(if still > 15 { tick * 5 } else { tick });
    }
    Ok(0)
}

fn status(router: &Router) -> Result<Value> {
    let state = load();
    let none = Rule::default();
    let rows: Vec<_> = watches(router)?
        .into_iter()
        .map(|(watch, s)| {
            let names = names(&watch.name);
            let name = |tag: &str| {
                let name = names.s(tag);
                if name.is_empty() {
                    tag.to_owned()
                } else {
                    name
                }
            };
            let rule = state
                .get(&watch.name)
                .filter(|r| r.key == watch.key())
                .unwrap_or(&none);
            let observed: Vec<_> = rule
                .observed
                .iter()
                .map(|r| {
                    json!({"host":r.host,"name":name(&r.node),"at":r.at,"bytes":r.bytes,
                    "mbps":median(&r.rates),"measured":r.rates.len(),"short":r.short,
                    "slow":r.rates.iter().filter(|v| **v < watch.limit()).count()})
                })
                .collect();
            let checks: Vec<_> = rule
                .checks
                .iter()
                .map(|c| {
                    let paths: Vec<_> = c
                        .paths
                        .iter()
                        .map(|p| {
                            json!({"node":p.node,"name":name(&p.node),"mbps":median(&p.rates),
                            "measured":p.rates.len(),"reason":p.reason})
                        })
                        .collect();
                    json!({"host":c.host,"at":c.at,"result":c.result,"reason":c.reason,
                    "http":c.http,"reserve":c.reserve,"paths":paths})
                })
                .collect();
            json!({"section":watch.name,"label":s.s("label"),"selector":watch.selector,
            "problem":watch.problem(),"device":watch.device,"host":watch.host,
            "limit":watch.limit(),"object":!watch.path.is_empty(),
            "clients":s.list("source_ip_cidr"),"excluded":s.list("excluded_source_ip_cidr"),
            "observed":observed,"checks":checks})
        })
        .collect();
    Ok(json!({"rules":rows}))
}

pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    match arg(args, 0) {
        "watch" => watch(router),
        "status" => {
            println!("{}", json_text(&status(router)?));
            Ok(0)
        }
        _ => Err(invalid("usage: diagnostics/delivery watch|status")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watch() -> Watch {
        Watch::new(
            &json!({".name":"video","action":"connection","node_probe":"1",
            "delivery_watch":"1","delivery_device":"192.168.1.50",
            "delivery_host":"*.cdn.example","delivery_path":"/public/sample.bin"}),
        )
        .unwrap()
    }
    fn connection(id: &str, host: &str, node: &str, download: u64) -> Value {
        json!({"id":id,"download":download,"chains":[node,"video-out"],
            "metadata":{"sourceIP":"192.168.1.50","host":host}})
    }
    /// One connection that downloads `windows` bytes, one window each 2 s.
    fn play(rule: &mut Rule, at: u64, windows: &[u64]) {
        let mut meter = Meter::default();
        let mut total = 0;
        let mut sample = |total: u64, elapsed| {
            let list = [connection("1", "r1.cdn.example", "a", total)];
            meter.sample(&watch(), &list, elapsed, rule, at)
        };
        sample(0, None);
        for bytes in windows {
            total += bytes;
            sample(total, Some(2.));
        }
        sample(total, Some(2.));
    }
    // 1 Mbit/s and 40 Mbit/s for two seconds.
    const LOW: u64 = 250_000;
    const HIGH: u64 = 10_000_000;

    #[test]
    fn only_the_device_the_mask_and_the_rule_count() {
        let watch = watch();
        let key = |c: Value| watch.matches(&c);
        let good = connection("1", "R1.cdn.example.", "a", 0);
        assert_eq!(
            key(good.clone()),
            Some(("r1.cdn.example".into(), "a".into()))
        );
        for host in ["cdn.example", "evilcdn.example", "r1.cdn.example.org", ""] {
            assert_eq!(key(connection("1", host, "a", 0)), None, "{host}");
        }
        let mut other = good.clone();
        other["metadata"]["sourceIP"] = "192.168.1.51".into();
        assert_eq!(key(other), None);
        let mut other = good;
        other["chains"] = json!(["a", "other-out"]);
        assert_eq!(key(other), None);
    }

    #[test]
    fn a_signed_link_is_not_a_test_object() {
        for (path, good) in [
            ("/public/sample.bin", true),
            ("/videoplayback/expire/1/ei/x/ip/203.0.113.1", false),
            ("/videoplayback?expire=1&sig=x", false),
            ("/file?token=x", false),
            ("/file#part", false),
            ("file", false),
        ] {
            let mut watch = watch();
            watch.path = path.into();
            assert_eq!(watch.problem().is_empty(), good, "{path}");
        }
    }

    #[test]
    fn a_player_that_loads_in_portions_is_not_slow() {
        let mut rule = Rule::default();
        // Portions with pauses: a low average, but no speed to measure.
        for n in 0..5 {
            play(&mut rule, 1000 + n, &[HIGH, 0, 0, 0, 0, 0, HIGH, LOW, 0, 0]);
        }
        let row = &rule.observed[0];
        assert!(row.rates.is_empty() && row.slow == 0 && row.short == 10);
        assert_eq!(rule.due(1005, 1), None);
        // One drop, and a slow transfer long after another.
        play(&mut rule, 1010, &[LOW; 6]);
        play(&mut rule, 1020, &[HIGH; 6]);
        play(&mut rule, 1030, &[LOW; 6]);
        play(&mut rule, 1030 + GAP + 1, &[LOW; 6]);
        let row = &rule.observed[0];
        assert_eq!(row.rates, [1., 40., 1., 1.]);
        assert_eq!(row.slow, 1);
        assert_eq!(rule.due(1030 + GAP + 1, 1), None);
    }

    #[test]
    fn repeated_drops_ask_for_a_check_once() {
        let mut rule = Rule::default();
        for at in [1000, 1060, 1120] {
            assert_eq!(rule.due(at, 1), None);
            play(&mut rule, at, &[HIGH, LOW, LOW, LOW, HIGH]);
        }
        let key = ("r1.cdn.example".to_string(), "a".to_string());
        assert_eq!(rule.due(1120, 1), Some(key.clone()));
        assert_eq!(rule.due(1200, 1), None, "the drops are over");
        rule.report(
            "a",
            Report {
                host: key.0.clone(),
                next: 500,
                ..Report::default()
            },
        );
        assert_eq!(rule.due(1120, 1), None);
        // A stream that never pauses is judged in parts.
        play(&mut rule, 1130, &[LOW; 45]);
        assert_eq!(rule.observed[0].slow, 3);
        assert_eq!(rule.due(1130, 499), None, "too early");
        assert_eq!(rule.due(1130, 500), Some(key));
    }

    #[test]
    fn a_closed_connection_ends_the_measurement() {
        let (mut rule, mut meter) = (Rule::default(), Meter::default());
        let total = |n: u64| n * HIGH;
        meter.sample(&watch(), &[], Some(2.), &mut rule, 1);
        for n in 1..=5 {
            let list = [
                connection("1", "r1.cdn.example", "a", total(n)),
                connection("2", "r1.cdn.example", "a", LOW * n),
            ];
            assert!(meter.sample(&watch(), &list, Some(2.), &mut rule, 1));
        }
        // The fast one closed: its last bytes must not look like a drop.
        for n in 6..=7 {
            let list = [connection("2", "r1.cdn.example", "a", LOW * n)];
            meter.sample(&watch(), &list, Some(2.), &mut rule, 1);
        }
        assert_eq!(rule.observed[0].rates, [41.]);
        assert_eq!(rule.observed[0].bytes, total(5) + LOW * 7);
    }

    fn path(node: &str, rates: &[f64]) -> Path {
        Path {
            node: node.into(),
            rates: rates.into(),
            ..Path::default()
        }
    }
    #[test]
    fn a_reserve_is_recommended_only_when_it_wins_every_round() {
        let slow = || path("a", &[1., 1.2, 0.9]);
        let verdict = |paths: &[Path]| {
            let (result, reserve) = super::verdict(paths, 5.);
            format!("{result} {reserve}")
        };
        let fast = [20., 18., 22.];
        assert_eq!(verdict(&[slow(), path("b", &fast)]), "recommend b");
        assert_eq!(
            verdict(&[slow(), path("b", &[6., 6., 6.]), path("c", &fast)]),
            "recommend c"
        );
        // Slow through every node: a general drop.
        assert_eq!(verdict(&[slow(), path("b", &[2., 2., 2.])]), "all_slow ");
        // The path of the node in use is fine.
        assert_eq!(
            verdict(&[path("a", &fast), path("b", &fast)]),
            "not_confirmed "
        );
        // Not the same in every round.
        assert_eq!(
            verdict(&[path("a", &[1., 9., 1.]), path("b", &fast)]),
            "unstable "
        );
        assert_eq!(verdict(&[slow(), path("b", &[20., 1., 20.])]), "unstable ");
        // Too little data.
        assert_eq!(verdict(&[slow(), path("b", &fast[..2])]), "no_data ");
        assert_eq!(verdict(&[path("a", &[1.]), path("b", &fast)]), "no_data ");
    }

    /// Runs a series with scripted answers: "code bytes seconds curl_exit".
    fn run(answers: impl Fn(&str) -> &'static str) -> (Report, u64, Vec<String>) {
        env::set_var("PROKOP_DELIVERY_ROUND_PAUSE_MS", "1");
        let mut asked = vec![];
        let nodes = vec!["a".into(), "b".into()];
        let (report, spent) = series(
            &watch(),
            "r1.cdn.example",
            nodes,
            || true,
            |node, p| {
                assert_eq!(p["url"], "https://r1.cdn.example/public/sample.bin");
                asked.push(node.to_string());
                let mut words = answers(node).splitn(2, '|');
                let output = words.next().unwrap();
                let exit = words.next().map_or(0, |v| v.parse().unwrap());
                probe::classify(exit, output, "206", MIN_OBJECT)
            },
        )
        .unwrap();
        (report, spent, asked)
    }
    #[test]
    fn a_series_compares_the_same_range_and_stops_early() {
        let good = "206 1250000 1.1 0.1";
        let (report, spent, asked) = run(|node| match node {
            "a" => "206 1000000 10.0 0.0|28",
            _ => good,
        });
        assert_eq!(
            (report.result.as_str(), report.reserve.as_str()),
            ("recommend", "b")
        );
        assert_eq!(report.paths[0].rates, [0.8; 3]);
        assert_eq!(report.paths[1].rates, [10.; 3]);
        assert_eq!(spent, 3 * 2_250_000);
        assert_eq!(asked.concat(), "abbaab");
        for (answer, reason, http) in [
            ("403 100 0.1 0.1", "refused", "403"),
            ("429 100 0.1 0.1", "refused", "429"),
            ("404 1500 0.1 0.1", "http_status", "404"),
            ("200 0 0.1 0.1|63", "no_range", "200"),
            ("206 1000 0.1 0.1", "short_body", "206"),
            ("000 0 10.0 0.0|28", "no_answer", "000"),
            ("206 900000 1.0 0.1|18", "transfer_failed", "206"),
        ] {
            let (report, _, asked) = run(|node| if node == "a" { answer } else { good });
            assert_eq!(asked, ["a"], "{answer}");
            assert_eq!(report.result, "no_data", "{answer}");
            assert_eq!(
                (report.reason.as_str(), report.http.as_str()),
                (reason, http)
            );
        }
        // A reserve that did not answer is left out, not penalized; a stub
        // page of another size is no answer.
        for answer in ["404 1500 0.1 0.1", "206 1249999 1.1 0.1"] {
            let (report, ..) = run(|node| if node == "b" { answer } else { good });
            assert_eq!(report.result, "not_confirmed", "{answer}");
            assert!(report.paths[1].rates.is_empty(), "{answer}");
        }
        let none = series(&watch(), "h", vec!["a".into()], || false, |_, _| json!({}));
        assert!(none.is_none());
    }
}
