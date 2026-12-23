//! Identify the instance behind procd (and possibly ujail), not a process
//! merely named sing-box. A controlled replacement fails closed on races.
use super::*;
use process::{argv, base, executable as exe, stat_field, ticks, Identity};
use std::collections::BTreeMap;

fn pids() -> impl Iterator<Item = String> {
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|s| process::valid_pid(s))
}
pub(in crate::router) fn core_processes() -> Option<BTreeMap<String, String>> {
    pids()
        .filter(|pid| is_core(pid))
        .map(|pid| ticks(&pid).map(|start| (pid, start)))
        .collect()
}
fn kind(path: &str) -> &'static str {
    match base(path) {
        "sing-box" => "current",
        "sing-box (deleted)" => "deleted",
        _ => "other",
    }
}
fn is_core(pid: &str) -> bool {
    kind(&exe(pid)) != "other"
}
fn age(from: &str, now: &str) -> Option<u64> {
    Some(decimal(now)?.checked_sub(decimal(from)?)? / 100)
}
pub(in crate::router) fn service(data: &Value) -> String {
    let Some(pid) = data["sing-box"]["instances"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, i)| i["running"] == true)
        .map(|(_, i)| i.s("pid"))
        .find(|pid| process::valid_pid(pid))
    else {
        return String::new();
    };
    if base(&exe(&pid)) != "ujail" {
        return pid;
    }
    let cmd = argv(&pid);
    let Some(x) = cmd.iter().position(|s| s == "--") else {
        return pid;
    };
    if cmd.get(x + 1).is_none_or(|s| base(s) != "sing-box")
        || cmd.get(x + 2).is_none_or(|s| s != "run")
    {
        return pid;
    }
    let mut children = pids().filter(|p| is_core(p) && stat_field(p, 1).as_ref() == Some(&pid));
    let child = children.next().filter(|_| children.next().is_none());
    child.unwrap_or(pid)
}
fn one_shot(args: &[String]) -> bool {
    let mut args = args.iter().skip(1);
    while let Some(word) = args.next() {
        match word.as_str() {
            "-c" | "--config" | "-C" | "--config-directory" | "-D" | "--directory" => {
                args.next();
            }
            _ if word.starts_with('-') => {}
            "check" | "version" | "format" | "rule-set" | "merge" | "generate" | "help"
            | "completion" => return true,
            _ => return false,
        }
    }
    false
}
fn probe() -> String {
    let dir = env_or("PROKOP_SMART_DETECT_DIR", "/var/run/prokop/smart-detect");
    Identity::load(format!("{dir}/probe.pid"))
        .filter(|i| {
            i.matches(
                "sing-box",
                &["sing-box", "run", "-c", &format!("{dir}/probe.json")],
                true,
                true,
            )
        })
        .map_or_else(String::new, |i| i.pid)
}
fn transient(pid: &str, probe: &str) -> bool {
    if pid == probe {
        return true;
    }
    let Some(start) = ticks(pid) else {
        return false;
    };
    let cmd = argv(pid);
    ticks(pid).as_ref() == Some(&start) && one_shot(&cmd)
}
fn count(skip: &str) -> usize {
    let probe = probe();
    pids()
        .filter(|pid| pid != skip && is_core(pid) && !transient(pid, &probe))
        .count()
}

struct Owned {
    id: Identity,
    args: Vec<String>,
}
impl Owned {
    fn words(&self) -> Vec<&str> {
        self.args.iter().map(String::as_str).collect()
    }
    fn live(&self) -> bool {
        self.id.matches("sing-box", &self.words(), true, true)
    }
}
fn bootstrap() -> Option<Owned> {
    let dir = env_or(
        "PROKOP_LIST_BOOTSTRAP_DIR",
        &state_dir().join("list-bootstrap").to_string_lossy(),
    );
    let id = Identity::load(format!("{dir}/sing-box.pid"))?;
    let process = Owned {
        id,
        args: vec![
            "sing-box".into(),
            "run".into(),
            "-c".into(),
            format!("{dir}/config.json"),
            "-D".into(),
            dir,
        ],
    };
    process.live().then_some(process)
}

fn verified(
    id: Identity,
    first: bool,
    total: usize,
    pid: &str,
    last: Option<&str>,
    second: bool,
) -> Option<Identity> {
    (process::valid_pid(&id.pid)
        && first
        && second
        && total == 1
        && pid == id.pid
        && last.is_some_and(|v| !id.ticks.is_empty() && v == id.ticks))
    .then_some(id)
}
fn stopped(expected: &str, now: Option<&str>, same: bool, total: usize, pid: &str) -> &'static str {
    if let Some(start) = now {
        if start != expected {
            return "reused";
        }
        if total > usize::from(same) {
            return "extra";
        }
        return "wait";
    }
    if total > 0 {
        "extra"
    } else if process::valid_pid(pid) {
        "wait"
    } else {
        "exited"
    }
}
pub(in crate::router) fn service_pid() -> String {
    service(&service_list())
}
fn service_list() -> Value {
    serde_json::from_str(&output(
        "ubus",
        &["call", "service", "list", r#"{"name":"sing-box"}"#],
    ))
    .unwrap_or_default()
}
struct Runtime<'a> {
    router: &'a Router,
    memo: Option<Value>,
}
impl Runtime<'_> {
    fn pid(&self) -> String {
        self.memo.as_ref().map_or_else(service_pid, service)
    }
    fn provenance(&self) -> Option<Identity> {
        let pid = self.pid();
        let start = ticks(&pid)?;
        if !is_core(&pid) {
            return None;
        }
        verified(
            Identity {
                pid: pid.clone(),
                ticks: start,
            },
            true,
            count(""),
            &self.pid(),
            ticks(&pid).as_deref(),
            is_core(&pid),
        )
    }
    fn matches(&self, name: &str) -> bool {
        self.provenance()
            .is_some_and(|p| kind(&exe(&p.pid)) == name && ticks(&p.pid).as_ref() == Some(&p.ticks))
    }
    fn conflict(&self, retries: usize) -> bool {
        for retry in 0..=retries {
            if retry > 0 {
                pause();
            }
            let boot = bootstrap();
            if count(boot.as_ref().map_or("", |p| &p.id.pid)) == 0 || self.provenance().is_some() {
                return false;
            }
            let pid = self.pid();
            if !pid.is_empty() {
                let start = ticks(&pid);
                if start.is_none() || !is_core(&pid) || self.pid() != pid || ticks(&pid) != start {
                    return true;
                }
            }
        }
        true
    }
    fn refused(&self, why: &str, id: Option<&Identity>) -> bool {
        let pid = id.map_or("0", |i| &i.pid);
        let ticks = id.map_or("0", |i| &i.ticks);
        let seen = self.pid();
        let total = count("");
        log("fatal",&format!("Controlled sing-box transition refused: {why} (expected_pid={pid}, expected_start_ticks={ticks}, observed_procd_pid={}, sing_box_process_count={total})",if seen.is_empty(){"0"}else{&seen}));
        false
    }
    fn wait_stale(&self, timeout: u64, transition: &str) -> bool {
        for turn in 0..=timeout {
            if turn > 0 {
                pause();
            }
            for what in [
                "waiting for stale procd PID",
                "confirming stale procd PID cleanup",
            ] {
                let total = count("");
                let pid = self.pid();
                if total > 0 {
                    return self.refused(
                        &format!("real sing-box appeared while {what} before {transition}"),
                        None,
                    );
                }
                if !pid.is_empty() {
                    break;
                }
                if what.starts_with("confirming") {
                    return true;
                }
            }
        }
        self.refused(
            &format!("timed out waiting for stale procd PID to clear before {transition}"),
            None,
        )
    }
    fn stop(&self, timeout: u64) -> bool {
        let total = count("");
        let pid = self.pid();
        if total == 0 {
            return pid.is_empty() || self.wait_stale(timeout, "stop");
        }
        let Some(id) = self.provenance() else {
            return self.refused("ownership is ambiguous before stop", None);
        };
        if !quiet(&core_init(), &["stop"]) {
            return self.refused("sing-box stop command failed", Some(&id));
        }
        for turn in 0..=timeout {
            if turn > 0 {
                pause();
            }
            let now = ticks(&id.pid);
            match stopped(
                &id.ticks,
                now.as_deref(),
                now.is_some() && is_core(&id.pid),
                count(""),
                &self.pid(),
            ) {
                "reused" => return self.refused("old PID was reused", Some(&id)),
                "extra" => {
                    return self.refused("extra sing-box appeared while stopping", Some(&id))
                }
                "exited" => return true,
                _ => {}
            }
        }
        self.refused(
            "timed out waiting for old managed runtime to exit",
            Some(&id),
        )
    }
    fn start(&self, timeout: u64) -> bool {
        let total = count("");
        let pid = self.pid();
        if total != 0 {
            return self.refused("unexpected sing-box exists before start", None);
        }
        if !pid.is_empty() && !self.wait_stale(timeout, "start") {
            return false;
        }
        if !self.router.check("singbox/providers", &["prepare-runtime"]) {
            return self.refused(
                "the sing-box runtime configuration could not be derived",
                None,
            );
        }
        if !start_detached(&core_init(), &["start"]) {
            return self.refused("sing-box start command failed", None);
        }
        for turn in 0..=timeout {
            if turn > 0 {
                pause();
            }
            if self.provenance().is_some() {
                return true;
            }
            if count("") > 1 {
                return self.refused("multiple sing-box processes appeared after start", None);
            }
        }
        self.refused(
            "new managed runtime did not become sole procd-owned process",
            None,
        )
    }
    fn replace(&self, timeout: u64) -> bool {
        self.stop(timeout) && self.start(timeout)
    }
    fn age_ticks(&self, initial: &str, start: &str) -> Option<u64> {
        // /proc/self/stat does not advance when the worker waits.
        // Advance its epoch monotonically, without forking cat on
        // each poll or mixing in a virtualized /proc/uptime.
        let elapsed = u64::try_from(self.router.started.elapsed().as_millis() / 10).ok()?;
        decimal(initial)?
            .checked_add(elapsed)?
            .checked_sub(decimal(start)?)
    }
    fn stable(&self, min: u64) -> bool {
        let pid = self.pid();
        is_core(&pid)
            && ticks(&pid)
                .zip(ticks(&std::process::id().to_string()))
                .and_then(|(start, initial)| self.age_ticks(&initial, &start))
                .is_some_and(|ticks| ticks / 100 >= min)
    }
    fn ready(&self, min: Option<u64>) -> bool {
        self.matches("current")
            && min.is_none_or(|n| self.stable(n))
            && ports_ready()
            && self
                .router
                .check("diagnostics/runtime", &["clash-api-ready"])
    }
    fn running(&self, params: &[&str], min: Option<u64>) -> bool {
        self.ready(min)
            && nft::table_present(arg(params, 2))
            && self.router.check(
                "nft/apply",
                &["tproxy-route-rule-present", arg(params, 1), arg(params, 3)],
            )
    }
}

fn core_init() -> String {
    env_or("PROKOP_SING_BOX_INIT", "/etc/init.d/sing-box")
}
pub(in crate::router) fn ports_ready() -> bool {
    #[cfg(target_os = "linux")]
    if !cfg!(feature = "test-fixtures") && listeners::ready() {
        return true;
    }
    standard_ports(&output("netstat", &["-ln"]))
}
pub(in crate::router) fn standard_ports(text: &str) -> bool {
    let port = env_or("SB_TPROXY_INBOUND_PORT", "1602");
    let v6 = env_or("SB_TPROXY_INBOUND6_ADDRESS", "::1");
    // Match complete endpoints: :5300 and :16020 are unrelated listeners.
    let bound = |endpoint: &str| text.split_whitespace().any(|field| field == endpoint);
    let listening = |host: &str| bound(&format!("{host}:{port}"));
    bound(&format!("{}:53", dns_address()))
        && (listening("0.0.0.0") || listening("127.0.0.1"))
        && (!ipv6_available()
            || listening(&v6)
            || listening(&format!("[{v6}]"))
            || listening("0:0:0:0:0:0:0:1")
            || listening("::"))
}
fn marker(path: &str, age: Option<u64>) -> Option<Identity> {
    let mut values = BTreeMap::new();
    let data = read(path);
    for (k, v) in data.lines().filter_map(|l| l.split_once('=')) {
        values.insert(k, v);
    }
    let pid = *values.get("pid")?;
    let start = *values.get("start_ticks")?;
    let stamp = decimal(values.get("created_at")?)?;
    if *values.get("format")? != "1" || decimal(pid).is_none() || decimal(start).is_none() {
        return None;
    }
    if let Some(max) = age {
        if now().as_secs().checked_sub(stamp)? > max {
            return None;
        }
    }
    Some(Identity {
        pid: pid.into(),
        ticks: start.into(),
    })
}
fn wait_upgrade(path: &str, timeout: u64, max: u64) -> bool {
    let mut exited = false;
    if let Some(m) = marker(path, Some(max)) {
        for turn in 0..=timeout {
            if turn > 0 {
                pause();
            }
            let Some(current) = ticks(&m.pid) else {
                exited = true;
                break;
            };
            if !is_core(&m.pid) || current != m.ticks {
                break;
            }
        }
    }
    remove_file(path);
    exited
}
fn same_mounts(pid: &str) -> bool {
    fs::read_link(format!("/proc/{pid}/ns/mnt"))
        .is_ok_and(|mnt| fs::read_link("/proc/self/ns/mnt").ok() == Some(mnt))
}
fn registered() -> Option<bool> {
    let data = service_list();
    data.is_object().then(|| !data["sing-box"].is_null())
}
fn drop_service() -> bool {
    registered() == Some(false)
        || quiet(
            "ubus",
            &["call", "service", "delete", r#"{"name":"sing-box"}"#],
        )
        || registered() == Some(false)
}
type Processes = BTreeMap<String, Owned>;
fn warn_unowned(owned: &Processes) {
    for pid in pids().filter(|p| !owned.contains_key(p) && is_core(p)) {
        let cmd = argv(&pid).join(" ");
        let mut line = cmd.chars().take(256).collect::<String>();
        if cmd.len() != line.len() {
            line.push_str("...");
        }
        log("warn",&format!("Prokop stop left running a sing-box process that Prokop does not own: pid={pid}, exe={}, command: {line}",exe(&pid)));
    }
}
impl Runtime<'_> {
    fn config(&self) -> Result<String> {
        let path = self
            .router
            .cursor()?
            .get(&format!("{}.settings.config_path", uci::package()))?;
        Ok(if path.is_empty() {
            "/etc/sing-box/config.json".into()
        } else {
            path
        })
    }
    fn owned(&self, config: &str) -> Processes {
        let mut tracked = Processes::new();
        let procd = self.pid();
        let marker = marker(
            &env_or(
                "PROKOP_MANAGED_UPGRADE_SING_BOX_MARKER",
                "/tmp/prokop-managed-upgrade-sing-box",
            ),
            None,
        );
        let binary = env_or("PROKOP_SING_BOX_BIN", "/usr/bin/sing-box");
        let runtime = runtime_config();
        for pid in pids() {
            let Some(start) = ticks(&pid) else {
                continue;
            };
            let path = exe(&pid);
            if kind(&path) == "other" {
                continue;
            }
            let args = argv(&pid);
            if args.is_empty() || ticks(&pid).as_ref() != Some(&start) {
                continue;
            }
            let launching = args.len() >= 4
                && base(&args[0]) == "sing-box"
                && args[1] == "run"
                && args[2] == "-c"
                && (args[3] == config || args[3] == runtime)
                && path.trim_end_matches(" (deleted)") == binary
                && same_mounts(&pid);
            if procd == pid
                || marker
                    .as_ref()
                    .is_some_and(|m| m.pid == pid && m.ticks == start)
                || launching
            {
                tracked.insert(
                    pid.clone(),
                    Owned {
                        id: Identity { pid, ticks: start },
                        args,
                    },
                );
            }
        }
        if let Some(boot) = bootstrap() {
            tracked.insert(boot.id.pid.clone(), boot);
        }
        tracked
    }
    fn stop_owned(&self, timeout: u64) -> Result<bool> {
        let config = self.config()?;
        let mut tracked = self.owned(&config);
        if !drop_service() {
            log(
                "fatal",
                "Prokop stop failed: procd did not drop the sing-box service",
            );
            return Ok(false);
        }
        for n in 0..=timeout.saturating_add(5) {
            tracked.extend(self.owned(&config));
            tracked.retain(|_, proc| proc.live());
            if tracked.is_empty() && self.pid().is_empty() {
                warn_unowned(&tracked);
                return Ok(true);
            }
            for proc in tracked.values() {
                proc.id.signal(
                    "sing-box",
                    &proc.words(),
                    true,
                    if n < timeout { "-TERM" } else { "-KILL" },
                );
            }
            pause();
        }
        let pids = tracked.keys().cloned().collect::<Vec<_>>().join(", ");
        log(
            "fatal",
            &format!(
                "Prokop stop failed: its sing-box processes did not exit: {pids}, procd pid {}",
                self.pid()
            ),
        );
        warn_unowned(&tracked);
        Ok(false)
    }
}

pub(in crate::router) fn ui_state(router: &Router, args: &[&str]) -> Result<Value> {
    let rt = Runtime {
        router,
        memo: Some(service_list()),
    };
    let min = decimal(arg(args, 4)).unwrap_or(2);
    let prokop = rt.running(args, Some(min));
    let running = prokop || rt.stable(min);
    let conflict = rt.conflict(0);
    let owned = if prokop {
        1
    } else {
        rt.owned(&rt.config()?).len()
    };
    Ok(
        json!({"prokop_running":prokop,"sing_box_running":running,"process_conflict":conflict,"owned_sing_box_processes":owned}),
    )
}

pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let at = |i| arg(args, i);
    let mode = at(0);
    let rt = Runtime { router, memo: None };
    let a = at(1);
    let b = at(2);
    let c = at(3);
    let timeout = decimal(a).unwrap_or(15);
    let min = decimal(at(4)).unwrap_or(2);
    let ok = match mode {
        "sing-box-service-pid" => {
            let pid = service(&input_json());
            if !pid.is_empty() {
                println!("{pid}");
            }
            true
        }
        "sing-box-service-runtime-pid" => {
            let pid = rt.pid();
            require(!pid.is_empty())?;
            println!("{pid}");
            true
        }
        "sing-box-service-running" => is_core(&rt.pid()),
        // An API timeout or a young procd instance is not a stopped process.
        "sing-box-absent" => {
            let list = service_list();
            list.is_object()
                && service(&list).is_empty()
                && core_processes().is_some_and(|p| p.is_empty())
        }
        "sing-box-process-count" => {
            println!("{}", count(""));
            true
        }
        "sing-box-single-owned-service-runtime" => rt.provenance().is_some(),
        "sing-box-current-owned-service-runtime" => rt.matches("current"),
        "sing-box-deleted-owned-service-runtime" => rt.matches("deleted"),
        "sing-box-process-conflict" => rt.conflict(3),
        "sing-box-one-shot-argv-fixture" => {
            one_shot(&strings(&serde_json::from_str(a).unwrap_or_default()))
        }
        "sing-box-exe-path-fixture" => kind(a) != "other",
        "sing-box-exe-kind-fixture" => {
            println!("{}", kind(a));
            true
        }
        "stopped-owned-pid-observation-fixture" => {
            println!(
                "{}",
                stopped(
                    a,
                    (b != "gone").then_some(b),
                    yes(c),
                    at(4).parse().unwrap_or_default(),
                    at(5)
                )
            );
            true
        }
        "verified-sing-box-runtime-fixture" => {
            let record = Identity {
                pid: a.into(),
                ticks: if b == "gone" { String::new() } else { b.into() },
            };
            let id = verified(
                record,
                yes(c),
                at(4).parse().unwrap_or_default(),
                at(5),
                (at(6) != "gone").then(|| at(6)),
                yes(at(7)),
            )
            .ok_or_else(failed)?;
            println!("{}:{}", id.pid, id.ticks);
            true
        }
        "write-managed-upgrade-sing-box-marker" => {
            let id = rt.provenance().ok_or_else(failed)?;
            let body = format!(
                "format=1\npid={}\nstart_ticks={}\ncreated_at={}\n",
                id.pid,
                id.ticks,
                now().as_secs()
            );
            replace(Path::new(a), body.as_bytes(), 0o600).is_ok()
        }
        "wait-managed-upgrade-sing-box-exit" => {
            wait_upgrade(a, decimal(b).unwrap_or_default(), decimal(c).unwrap_or(120))
        }
        "managed-upgrade-marker-fresh" => marker(a, Some(decimal(b).unwrap_or(120))).is_some(),
        "sing-box-service-stable" => rt.stable(decimal(a).unwrap_or(2)),
        "process-age-seconds-fixture" => {
            println!("{}", age(a, b).ok_or_else(failed)?);
            true
        }
        "sing-box-pid-replaced-fixture" => {
            decimal(b).is_some_and(|n| n > 0 && decimal(a) != Some(n)) && yes(c)
        }
        "sing-box-reload-previous-pid-fixture" => {
            println!(
                "{}",
                if b == c {
                    0
                } else {
                    decimal(a).unwrap_or_default()
                }
            );
            true
        }
        "sing-box-runtime-reload-needed-fixture" => yes(c) || a != b,
        "stop-managed-sing-box-runtime" => rt.stop(timeout),
        "start-managed-sing-box-runtime" => rt.start(timeout),
        "controlled-replace-managed-sing-box-runtime" => rt.replace(timeout),
        "reload-sing-box-runtime" => {
            if !yes(at(4)) && b == c {
                log(
                    "info",
                    "sing-box reload skipped: configuration is unchanged",
                );
                return Ok(0);
            }
            log("info", "Reloading sing-box runtime");
            if !rt
                .replace(decimal(&env_or("PROKOP_SING_BOX_RELOAD_PID_TIMEOUT", "15")).unwrap_or(15))
            {
                return Err(fatal("Controlled sing-box replacement failed. Aborted."));
            }
            true
        }
        "stop-owned-sing-box-runtime" => rt.stop_owned(timeout)?,
        "foreign-sing-box-present" => {
            let owned = rt.owned(&rt.config()?);
            let probe = probe();
            pids().any(|p| !owned.contains_key(&p) && is_core(&p) && !transient(&p, &probe))
        }
        "owned-sing-box-process-count" => {
            println!("{}", rt.owned(&rt.config()?).len());
            true
        }
        "single-ready-sing-box-runtime" => rt.ready(None),
        "wait-single-ready-sing-box-runtime" => {
            for turn in 0..=timeout {
                if turn > 0 {
                    pause();
                }
                if stop_requested() {
                    return Ok(1);
                }
                if rt.ready(None) {
                    return Ok(0);
                }
            }
            false
        }
        "prokop-running" => rt.running(args, None),
        "prokop-stably-running" => rt.running(args, Some(min)),
        "wait-prokop-stable-start" => (0..=decimal(at(5)).unwrap_or(8)).any(|turn| {
            if turn > 0 {
                pause();
            }
            rt.running(args, Some(min))
        }),
        "ui-runtime-state" => {
            println!("{}", json_text(&ui_state(router, args)?));
            true
        }
        _ => return Err(Failure(1, "Usage: service/state <operation> ...".into())),
    };
    Ok(u8::from(!ok))
}

#[test]
fn poll_counts_time_since_the_waiter_started() {
    let router = Router::native("/usr/lib/prokop");
    let poll = || Runtime {
        router: &router,
        memo: None,
    };
    // Model a child launched one tick after its waiting parent. A new
    // service query must still include time spent between two queries.
    assert_eq!(poll().age_ticks("99", "90000000"), None);
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(poll().age_ticks("100", "101").is_some_and(|age| age >= 3));
    assert!(poll().age_ticks("100", "99999999").is_none());
}
