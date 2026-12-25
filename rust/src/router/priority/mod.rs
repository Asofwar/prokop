//! Priority selectors, transport health checks and manual pin protection.
use super::*;
use std::collections::HashMap;
use std::time::Duration;
mod health;
pub(super) mod pin;
mod runtime;
pub(super) mod temporary;
use health::*;
use runtime::*;

const QUARANTINE: u64 = 60;
const RECHECK: u64 = 180;
fn report(level: &str, message: &str) {
    log(level, &format!("priority: {message}"))
}
fn health_file() -> PathBuf {
    state_dir().join("priority-health.json")
}
fn ms(v: &Value, name: &str, default: u64) -> u64 {
    let text = v.s(name);
    if text.bytes().all(|c| c.is_ascii_digit()) {
        return default;
    }
    duration(&text)
        .filter(|n| n.is_finite() && *n > 0.)
        .map_or(default, |n| (n * 1000.).round() as u64)
}
struct Group {
    tag: String,
    levels: Vec<Vec<String>>,
    health_url: String,
    active: u64,
    recovery: u64,
    recovery_threshold: u64,
    fastest: u64,
    timeout: String,
    pick_fastest: bool,
    faster: bool,
    payload: bool,
    app: Value,
    probe_tag: String,
    proxy: String,
}
impl Group {
    fn new(v: &Value, name: &str) -> Self {
        let levels = v
            .items("levels")
            .iter()
            .map(|level| {
                strings(&level["outbounds"])
                    .into_iter()
                    .filter(|tag| !tag.is_empty())
                    .collect::<Vec<_>>()
            })
            .filter(|l| !l.is_empty())
            .collect();
        let probe_tag = v.s("probe_tag");
        let port = v.number("probe_port", 0);
        let probe = !probe_tag.is_empty() && (1..=65535).contains(&port);
        let interval = |k, d| ms(v, k, d).div_ceil(1000).max(1);
        Self {
            tag: if v.s("tag").is_empty() {
                name.into()
            } else {
                v.s("tag")
            },
            levels,
            health_url: if v.s("health_url").is_empty() {
                probe::DEFAULT_URL.into()
            } else {
                v.s("health_url")
            },
            active: interval("active_check_interval", 5000),
            recovery: interval("recovery_check_interval", 15000),
            recovery_threshold: recovery::threshold(v, "recovery_success_threshold").unwrap_or(1),
            fastest: interval("fastest_check_interval", 180000),
            timeout: ms(v, "check_timeout", 2000).to_string(),
            pick_fastest: v.on("pick_fastest"),
            faster: v.on("switch_to_faster_same_priority"),
            payload: probe && v["payload_check"] == true,
            app: if probe {
                probe::profile(&v["app_check"], false).unwrap_or_default()
            } else {
                Value::Null
            },
            probe_tag,
            proxy: format!(
                "http://{}:{port}",
                env_or("SB_SERVICE_MIXED_INBOUND_ADDRESS", "127.0.0.1")
            ),
        }
    }
    fn policy(&self) -> Option<&Value> {
        (self.app["mode"] == "enforce" && self.app["stable"].is_object())
            .then_some(&self.app["stable"])
    }
    fn select(
        &self,
        levels: std::ops::RangeInclusive<usize>,
        skip: &str,
        mut probe: impl FnMut(&str) -> Option<u64>,
    ) -> Option<Node> {
        for (level, tags) in self
            .levels
            .iter()
            .enumerate()
            .filter(|(i, _)| levels.contains(i))
        {
            let mut best: Option<Node> = None;
            for tag in tags {
                if tag == skip {
                    continue;
                }
                let Some(delay) = probe(tag) else { continue };
                if best.as_ref().is_none_or(|n| delay < n.delay) {
                    best = Some(Node {
                        tag: tag.clone(),
                        level,
                        delay,
                    });
                }
                if !self.pick_fastest {
                    break;
                }
            }
            if best.is_some() {
                return best;
            }
        }
        None
    }
    fn faster(
        &self,
        level: usize,
        active: &str,
        mut probe: impl FnMut(&str) -> Option<u64>,
    ) -> Option<Node> {
        let mut current = None;
        let mut best: Option<Node> = None;
        for tag in self.levels.get(level)? {
            let delay = probe(tag);
            if tag == active {
                current = delay
            }
            if let Some(delay) = delay {
                if best.as_ref().is_none_or(|n| delay < n.delay) {
                    best = Some(Node {
                        tag: tag.clone(),
                        level,
                        delay,
                    })
                }
            }
        }
        best.filter(|n| n.tag != active && current.is_some_and(|v| n.delay < v))
    }
}
struct Node {
    tag: String,
    level: usize,
    delay: u64,
}
trait Probes {
    fn delay(&mut self, group: &Group, tag: &str) -> Option<u64>;
    fn payload(&mut self, group: &Group, tag: &str) -> bool;
    fn app(&mut self, group: &Group, tag: &str) -> Value;
    fn switch(&mut self, group: &str, tag: &str) -> bool;
}
impl Probes for &Router {
    fn delay(&mut self, g: &Group, tag: &str) -> Option<u64> {
        let data = clash(self, &["get_proxy_latency", tag, &g.timeout, &g.health_url])?;
        decimal(&data.s("delay"))
    }
    fn payload(&mut self, g: &Group, tag: &str) -> bool {
        if !self.switch(&g.probe_tag, tag) {
            return false;
        }
        let out = output(
            "curl",
            &[
                "-q",
                "--globoff",
                "--noproxy",
                "",
                "-sS",
                "-o",
                "/dev/null",
                "-w",
                "%{http_code} %{size_download}",
                "--max-time",
                &env_or("PROKOP_PRIORITY_PAYLOAD_MAX_TIME", "15"),
                "-x",
                &g.proxy,
                &env_or(
                    "PROKOP_PRIORITY_PAYLOAD_URL",
                    "https://speed.cloudflare.com/__down?bytes=32768",
                ),
            ],
        );
        let fields: Vec<_> = out.split_ascii_whitespace().collect();
        fields.len() == 2
            && decimal(fields[0]).is_some_and(|v| (200..300).contains(&v))
            && decimal(fields[1])
                .is_some_and(|n| n >= number_env("PROKOP_PRIORITY_PAYLOAD_BYTES", 32768))
    }
    fn app(&mut self, g: &Group, tag: &str) -> Value {
        if !self.switch(&g.probe_tag, tag) {
            return json!({"status":"inconclusive","reason":"probe_not_switched"});
        }
        probe::request(&g.proxy, &g.app)
    }
    fn switch(&mut self, group: &str, tag: &str) -> bool {
        clash(self, &["set_group_proxy", group, tag, "auto"]).is_some()
    }
}
fn groups() -> Vec<Group> {
    let mut groups = vec![];
    for cache in section_caches() {
        for (name, v) in cache["priorityGroups"].as_object().into_iter().flatten() {
            let group = Group::new(v, name);
            if !group.tag.is_empty() && !group.levels.is_empty() {
                groups.push(group)
            }
        }
    }
    groups
}
fn fixture(scenario: Value) -> Value {
    struct Scenario<'a> {
        source: &'a Value,
        downloads: Vec<String>,
        checks: Vec<String>,
    }
    impl Probes for Scenario<'_> {
        fn delay(&mut self, _: &Group, tag: &str) -> Option<u64> {
            decimal(&self.source["latencies"].s(tag))
        }
        fn payload(&mut self, _: &Group, tag: &str) -> bool {
            self.downloads.push(tag.into());
            self.source["payload"][tag] == true
        }
        fn app(&mut self, _: &Group, tag: &str) -> Value {
            self.checks.push(tag.into());
            json!({"status":self.source["app"].opt(tag,"success"),"reason":"fixture"})
        }
        fn switch(&mut self, _: &str, _: &str) -> bool {
            true
        }
    }
    let group = Group::new(&scenario["group"], "fixture");
    let mut health = Health::default();
    let mut rounds = vec![];
    for round in scenario.items("rounds") {
        let mut source = Scenario {
            source: &scenario,
            downloads: vec![],
            checks: vec![],
        };
        let time = round.number("now", 0) as u64;
        let selected = group.select(
            round.number("level_start", 0) as usize..=usize::MAX,
            &round.s("skip"),
            |tag| health.check(&group, tag, &mut source, time),
        );
        let mut tags: Vec<_> = health
            .quarantine
            .iter()
            .filter_map(|(tag, until)| (*until > time).then_some(tag))
            .collect();
        tags.sort_unstable();
        let mut answer = json!({"selected":selected.map(|n|n.tag).unwrap_or_default(),"downloads":source.downloads,"quarantined":tags});
        if group.app.is_object() {
            answer["app_checks"] = json!(source.checks)
        }
        rounds.push(answer)
    }
    Value::Array(rounds)
}
pub(super) fn action(mut router: &Router, args: &[&str]) -> Result<u8> {
    let [op, a, b, c, d, e] = std::array::from_fn(|i| arg(args, i));
    let process = process::Worker::new(
        router,
        "singbox/priority",
        "PROKOP_PRIORITY_PID_FILE",
        "priority.pid",
    );
    let result=match op{
        "start-runtime"|"stop-runtime"=>{
            process.stop();remove_file(health_file());
            let pin=|op|router.check("singbox/pin_guard",&[op]);
            pin("stop-runtime");
            if op=="start-runtime"{
                if !pin("start-runtime"){report("warn","Could not start the pin guard")}
                if !groups().is_empty(){process.start()?}
            }
            return Ok(0)
        }
        "worker"=>return Ok(worker(router)),
        "health-status"=>{
            let data=read_json(health_file());
            if data.is_null()||uptime().saturating_sub(data.number("uptime",0) as u64)>30{json!({"available":false})}
            else{json!({"available":true,"uptime":uptime(),"groups":data["groups"]})}
        }
        "select-fixture"|"select-faster-fixture"=>{
            let group=Group::new(&read_json(a),"fixture");
            let delays=read_json(b);
            let probe=|tag:&str|decimal(&delays.s(tag));
            let start=c.parse::<usize>().unwrap_or_default();
            let selected=if op=="select-faster-fixture"{group.faster(start,d,probe)}
                else{group.select(start..=d.parse::<usize>().unwrap_or_default(),e,probe)};
            selected.map_or_else(||json!({}),|n|json!({"tag":n.tag,"levelIndex":n.level,"delay":n.delay}))
        }
        "payload-fixture"=>fixture(read_json(a)),
        "app-check-transfer-fixture"=>router.app(&Group::new(&read_json(a),"fixture"),b),
        "payload-transfer-fixture"=>return Ok(u8::from(!router.payload(&Group::new(&read_json(a),"fixture"),b))),
        _=>return Err(Failure(1,"Usage: singbox/priority <start-runtime|stop-runtime|worker|select-fixture|select-faster-fixture>".into()))
    };
    println!("{}", json_text(&result));
    Ok(0)
}
