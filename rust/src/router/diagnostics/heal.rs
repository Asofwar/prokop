//! Local-only recovery. The public health read never launches an action.
//! Manual and scheduled work take the same non-blocking lifecycle locks.
use super::*;
use serde::{Deserialize, Serialize};

const WINDOW: u64 = 3600;
const LIMIT: usize = 3;
const CHECKS: [Action; 3] = [Action::SingBox, Action::DnsMonitor, Action::DnsConfig];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    SingBox,
    DnsMonitor,
    DnsConfig,
}

impl Action {
    fn key(self) -> &'static str {
        match self {
            Self::SingBox => "sing_box",
            Self::DnsMonitor => "dns_monitor",
            Self::DnsConfig => "dns_config",
        }
    }
    fn automatic(self, cfg: &Value) -> bool {
        match self {
            Self::SingBox => cfg.on("self_heal_sing_box"),
            Self::DnsMonitor => cfg.on("self_heal_dns_monitor"),
            Self::DnsConfig => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Checking,
    Recovered,
    InvalidConfig,
    StartFailed,
    StillDown,
    RolledBack,
    RepairFailed,
}

#[derive(Serialize, Deserialize)]
struct Attempt {
    action: Action,
    automatic: bool,
    at: i64,
    uptime: u64,
    result: Outcome,
}

fn journal() -> PathBuf {
    state_dir().join("self-heal.json")
}
fn history() -> Vec<Attempt> {
    let data = bounded_json(journal(), 8192);
    serde_json::from_value::<Vec<Attempt>>(data).unwrap_or_default()
}
fn save(log: &[Attempt]) -> Result<()> {
    private_json(journal(), &json!(log))?;
    Ok(())
}

// Keep an independent budget per action. Monotonic uptime drives limits,
// wall time is only for displaying when an attempt happened.
fn retry(log: &[Attempt], action: Action, now: u64) -> (&'static str, u64) {
    let mut ages = log
        .iter()
        .rev()
        .filter(|e| e.action == action)
        .map(|e| (now.saturating_sub(e.uptime), e.result))
        .filter(|(age, _)| *age < WINDOW);
    let Some((last, outcome)) = ages.next() else {
        return ("", 0);
    };
    let previous = ages.next();
    let repeated =
        outcome != Outcome::Recovered && previous.is_some_and(|(_, r)| r != Outcome::Recovered);
    let pause = (if repeated { 120u64 } else { 60 }).saturating_sub(last);
    // The oldest attempt can expire before the most recent cooldown ends.
    if let Some((oldest, _)) = ages.next() {
        return ("rate_limit", (WINDOW - oldest).max(pause));
    }
    if pause > 0 {
        return ("cooldown", pause);
    }
    ("", 0)
}

fn component_lock() -> String {
    runtime_file("UPDATES_LOCK_DIR", "component-action.lock")
}
fn blocked(router: &Router, info: &Value, locked: bool) -> Option<&'static str> {
    let p = &info["ui"]["service"]["prokop"];
    if info["package_pending"] == true
        || (!locked && lock::busy(component_lock()))
        || uninstall::busy(router)
        || exists(env_or(
            "PROKOP_MANAGED_UPGRADE_SING_BOX_MARKER",
            "/tmp/prokop-managed-upgrade-sing-box",
        ))
        || info["ui"]["actions"]
            .items("component")
            .iter()
            .any(|v| v.on("running"))
    {
        return Some("updating");
    }
    if info["restore_guard"] == true || snapshots::busy(router) {
        return Some("restoring");
    }
    if info["runtime_guard"] == true
        || info["reload_busy"] == true
        || matches!(
            p.s("status").as_str(),
            "starting" | "stopping" | "reloading" | "restarting"
        )
        || exists(runtime_file("PROKOP_PENDING_RELOAD_FILE", "reload.pending"))
    {
        return Some("busy");
    }
    if stop_requested() || p.on("stopped_by_user") {
        return Some("stopped");
    }
    if read(state_dir().join("shutdown_correctly")).trim() != "0" {
        return Some("inactive");
    }
    if p["running"].is_null() || p.on("restart_blocked") {
        return Some("unknown");
    }
    None
}

fn missing_core(router: &Router) -> bool {
    router.check("service/state", &["sing-box-absent"])
        && state::poll("prokop-running", |a| {
            nft::table_present(a[2])
                && router.check("nft/apply", &["tproxy-route-rule-present", a[1], a[3]])
        })
}

fn managed_config(router: &Router, cfg: &Value) -> Option<String> {
    let path = if hot_update(cfg) {
        runtime_config()
    } else {
        cfg.s("config_path")
    };
    let db = router.cursor().ok()?.section("sing-box", "main");
    (db.on("enabled")
        && db.s("conffile") == path
        && Path::new(&path).is_absolute()
        && Path::new(&path).is_file())
    .then_some(path)
}

fn reason(router: &Router, action: Action, cfg: &Value, info: &Value) -> &'static str {
    let p = &info["ui"]["service"]["prokop"];
    match action {
        Action::SingBox => {
            if p.on("running") || info["ui"]["service"]["sing_box"].on("running") {
                return "healthy";
            }
            if !missing_core(router) {
                return "unknown";
            }
            if managed_config(router, cfg).is_none() {
                return "unmanaged";
            }
            "missing"
        }
        _ if !p.on("running") => "wait_for_core",
        Action::DnsMonitor => {
            if !failover::monitor_expected(cfg) {
                return "not_needed";
            }
            if failover::monitor_running(router) {
                "healthy"
            } else {
                "missing"
            }
        }
        Action::DnsConfig => {
            if cfg.on("dont_touch_dhcp") || p.on("dhcp_user_managed") || !p.on("dns_configured") {
                return "unmanaged";
            }
            if uci::pending("dhcp", "PROKOP_DHCP_SAVEDIR") {
                return "pending_changes";
            }
            match p.s("dns_complete").as_str() {
                "0" => "drift",
                "1" => "healthy",
                _ => "unknown",
            }
        }
    }
}
fn needed(why: &str) -> bool {
    matches!(why, "missing" | "drift")
}
fn skip(why: &str) -> Value {
    json!({"status":"skipped","reason":why})
}

pub(super) fn status(router: &Router, info: &Value) -> Value {
    let cfg = router.settings().unwrap_or_default();
    let now = uptime();
    let log = history();
    let mut checks = json!({});
    let guard = blocked(router, info, false);
    for action in CHECKS {
        let condition = guard.unwrap_or_else(|| reason(router, action, &cfg, info));
        let (delay, seconds) = if needed(condition) {
            retry(&log, action, now)
        } else {
            ("", 0)
        };
        checks[action.key()] = json!({"condition":condition,"available":needed(condition)&&seconds==0,
            "automatic":action.automatic(&cfg),"retry_after":seconds,
            "reason":if seconds>0{delay}else{condition},
            "last":log.iter().rev().find(|e|e.action==action)});
    }
    json!({"checks":checks,"events":log,"switches":switches::recent(),"limit":LIMIT,"window":WINDOW})
}

fn start_core(
    router: &Router,
    path: &str,
    automatic: bool,
) -> std::result::Result<Outcome, &'static str> {
    let Ok(out) = Temp::new() else {
        return Ok(Outcome::RepairFailed);
    };
    if !singbox::check(path, &out.0).is_ok_and(|(rc, _)| rc == 0) {
        return Ok(Outcome::InvalidConfig);
    }
    // Checking a large configuration can take seconds. Re-read the intent,
    // all transition guards and the process identity just before launch.
    let cfg = router.settings().map_err(|_| "unknown")?;
    if automatic && !Action::SingBox.automatic(&cfg) {
        return Err("disabled");
    }
    let info = health::current(router, true);
    if let Some(why) = blocked(router, &info, true) {
        return Err(why);
    }
    if managed_config(router, &cfg).as_deref() != Some(path)
        || !missing_core(router)
        || stop_requested()
    {
        return Err("changed");
    }
    let ok = router.check("service/state", &["start-managed-sing-box-runtime", "4"]);
    let ready = state::poll("wait-prokop-stable-start", |params| {
        let mut args = params.to_vec();
        args.push("5");
        router.check("service/state", &args)
    });
    Ok(if ok && ready && !stop_requested() {
        Outcome::Recovered
    } else if ok {
        Outcome::StillDown
    } else {
        Outcome::StartFailed
    })
}

fn run(router: &Router, action: Action, automatic: bool) -> Result<Value> {
    let Some(_components) = lock::Guard::try_acquire(component_lock()) else {
        return Ok(skip("updating"));
    };
    let Some(_runtime) = lock::Guard::try_acquire(reload_dir()) else {
        return Ok(skip("busy"));
    };
    let cfg = router.settings()?;
    if automatic && !action.automatic(&cfg) {
        return Ok(skip("disabled"));
    }
    let first = health::current(router, true);
    let condition =
        blocked(router, &first, true).unwrap_or_else(|| reason(router, action, &cfg, &first));
    if !needed(condition) {
        return Ok(skip(condition));
    }
    let now = uptime();
    let mut log = history();
    let (delay, seconds) = retry(&log, action, now);
    if seconds > 0 {
        return Ok(skip(delay));
    }
    // Reserve the attempt before touching a service. Keep the last three
    // entries of each action so one noisy service cannot evict another's cap.
    if log.iter().filter(|e| e.action == action).count() >= LIMIT {
        if let Some(index) = log.iter().position(|e| e.action == action) {
            log.remove(index);
        }
    }
    log.push(Attempt {
        action,
        automatic,
        at: ui::seconds(),
        uptime: now,
        result: Outcome::Checking,
    });
    save(&log)?;
    let result = match action {
        Action::SingBox => match start_core(
            router,
            &managed_config(router, &cfg).unwrap_or_default(),
            automatic,
        ) {
            Ok(outcome) => outcome,
            Err(why) => {
                log.pop();
                save(&log)?;
                return Ok(skip(why));
            }
        },
        Action::DnsMonitor => {
            if failover::resume_monitor(router) {
                pause();
                if failover::monitor_running(router) && !stop_requested() {
                    Outcome::Recovered
                } else {
                    Outcome::StillDown
                }
            } else {
                Outcome::StartFailed
            }
        }
        Action::DnsConfig => match dns::repair_forwarder(router) {
            Ok(true) => Outcome::Recovered,
            Ok(false) => Outcome::RolledBack,
            Err(_) => Outcome::RepairFailed,
        },
    };
    log.last_mut().unwrap().result = result;
    save(&log)?;
    // A cached failed UI snapshot must not mask a successful repair.
    remove_file(
        Path::new(&env_or("PROKOP_UI_STATE_DIR", "/var/run/prokop/ui-state")).join("current.json"),
    );
    Ok(
        json!({"action":action,"status":if result==Outcome::Recovered{"recovered"}else{"failed"},"reason":result}),
    )
}

pub(super) fn repair(router: &Router, name: &str, confirm: &str) -> Result<Value> {
    let Some(action) = CHECKS.into_iter().find(|k| k.key() == name) else {
        return Ok(skip("invalid_action"));
    };
    if action == Action::DnsConfig && confirm != "confirm" {
        return Ok(skip("confirmation_required"));
    }
    run(router, action, false)
}

pub(in crate::router) fn due(router: &Router) -> bool {
    if stop_requested()
        || read(state_dir().join("shutdown_correctly")).trim() != "0"
        || lock::busy(reload_dir())
        || lock::busy(component_lock())
    {
        return false;
    }
    let Ok(cfg) = router.settings() else {
        return false;
    };
    let now = uptime();
    let log = history();
    let ready = |action: Action| action.automatic(&cfg) && retry(&log, action, now).1 == 0;
    (ready(Action::SingBox) && router.check("service/state", &["sing-box-absent"]))
        || (ready(Action::DnsMonitor)
            && failover::monitor_expected(&cfg)
            && !failover::monitor_running(router))
}

pub(super) fn automatic(router: &Router) {
    let Ok(cfg) = router.settings() else { return };
    for action in CHECKS {
        if !action.automatic(&cfg) || retry(&history(), action, uptime()).1 != 0 {
            continue;
        }
        if let Ok(answer) = run(router, action, true) {
            if answer["status"] != "skipped" {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attempt(t: u64, result: Outcome) -> Attempt {
        Attempt {
            action: Action::SingBox,
            automatic: true,
            at: 0,
            uptime: t,
            result,
        }
    }

    #[test]
    fn delays_grow_until_the_oldest_attempt_expires() {
        let mut events = vec![attempt(1, Outcome::InvalidConfig)];
        assert_eq!(retry(&events, Action::SingBox, 60), ("cooldown", 1));
        assert_eq!(retry(&events, Action::SingBox, 61), ("", 0));
        events.push(attempt(61, Outcome::StillDown));
        assert_eq!(retry(&events, Action::SingBox, 61), ("cooldown", 120));
        assert_eq!(retry(&events, Action::SingBox, 181), ("", 0));
        events.push(attempt(181, Outcome::Checking));
        assert_eq!(retry(&events, Action::SingBox, 3600), ("rate_limit", 1));
        assert_eq!(retry(&events, Action::DnsMonitor, 181), ("", 0));
        assert_eq!(retry(&events, Action::SingBox, 3601), ("", 0));
    }

    #[test]
    fn a_window_ending_during_backoff_does_not_shorten_the_pause() {
        let log = [
            attempt(1, Outcome::StartFailed),
            attempt(3400, Outcome::StartFailed),
            attempt(3550, Outcome::StartFailed),
        ];
        assert_eq!(retry(&log, Action::SingBox, 3550), ("rate_limit", 120));
        assert_eq!(retry(&log, Action::SingBox, 3601), ("cooldown", 69));
        assert_eq!(retry(&log, Action::SingBox, 3670), ("", 0));
    }

    #[test]
    fn a_verified_repair_resets_backoff_but_keeps_the_hourly_budget() {
        let mut events = vec![
            attempt(11, Outcome::StartFailed),
            attempt(71, Outcome::Recovered),
        ];
        assert_eq!(retry(&events, Action::SingBox, 71), ("cooldown", 60));
        assert_eq!(retry(&events, Action::SingBox, 131), ("", 0));
        events.push(attempt(131, Outcome::Recovered));
        assert_eq!(retry(&events, Action::SingBox, 131), ("rate_limit", 3480));
    }
}
