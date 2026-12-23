//! DNS failover uses the same server order and health ports as the config
//! generator. The lifecycle owns applying and verifying the candidate.
use super::*;
use generator::dns::{health_port, Selection};
use std::time::{Duration, Instant};

const GROUPS: [&str; 2] = ["bootstrap", "main"];
pub(super) fn state_file() -> String {
    runtime_file("PROKOP_DNS_FAILOVER_STATE_FILE", "dns-failover.json")
}
pub(super) fn interval(cfg: &Value, key: &str, default: u64) -> u64 {
    let value = cfg.s(key);
    if value.bytes().all(|b| b.is_ascii_digit()) {
        return default;
    }
    duration(&value)
        .filter(|s| s.is_finite() && *s > 0.)
        .map_or(default, |s| {
            (((s * 1000.).round() as u64).div_ceil(1000)).max(1)
        })
}
pub(super) fn probe(cfg: &Value, kind: &str, i: usize, timeout: u64) -> bool {
    let ipv6 = cfg["dns_strategy"] == "ipv6_only";
    let address = env_or("PROKOP_DNS_HEALTH_ADDRESS", &dns_address());
    let answer = output(
        "dig",
        &[
            "-p",
            &health_port(kind, i).to_string(),
            &format!("@{address}"),
            "example.com",
            if ipv6 { "AAAA" } else { "A" },
            "+short",
            &format!("+timeout={timeout}"),
            "+tries=1",
        ],
    );
    answer
        .lines()
        .map(str::trim)
        .any(|ip| !ip.contains('/') && crate::ip::list_family(ip) == Some(if ipv6 { 6 } else { 4 }))
}
fn verification(previous: &Value, candidate: &Value) -> [bool; 2] {
    [
        previous.number("bootstrap_index", 0) != candidate.number("bootstrap_index", 0)
            && candidate.items("bootstrap_servers").len() > 1,
        previous.number("main_index", 0) != candidate.number("main_index", 0),
    ]
}
fn verify(router: &Router, path: &str, commit: bool) -> Result<()> {
    let cfg = router.settings()?;
    let state = Selection::load(&cfg, &read_json(path), true).map_err(|_| failed())?;
    if commit {
        fs::rename(path, state_file())?;
        return Ok(());
    }
    let previous = Selection::load(&cfg, &read_json(state_file()), false)?;
    let [bootstrap, main] = verification(&previous.json(), &state.json());
    let timeout = interval(&cfg, "dns_check_timeout", 2);
    require(!main || probe(&cfg, "active", 0, timeout))?;
    require(!bootstrap || probe(&cfg, "bootstrap", state.boot_index, timeout))
}
#[derive(Clone, Copy)]
struct Choice {
    index: usize,
    reason: &'static str,
    alive: bool,
}
fn choose(len: usize, current: usize, recovery: bool, alive: impl Fn(usize) -> bool) -> Choice {
    let recovering = recovery && current > 0;
    if !recovering && alive(current) {
        return Choice {
            index: current,
            reason: "alive",
            alive: true,
        };
    }
    for i in 0..if recovering { current.min(len) } else { len } {
        if i != current && alive(i) {
            return Choice {
                index: i,
                reason: if i < current {
                    "recovery"
                } else {
                    "active_dead"
                },
                alive: true,
            };
        }
    }
    Choice {
        index: current,
        reason: "all_down",
        alive: false,
    }
}
fn confirm(failures: &mut u64, healthy: bool, threshold: u64) -> bool {
    if healthy {
        *failures = 0;
        return false;
    }
    *failures = failures.saturating_add(1);
    *failures >= threshold
}
#[derive(Default)]
struct Health {
    down: [bool; 2],
    failures: [u64; 2],
    pending: [recovery::Recovery<usize>; 2],
}

fn recovery_threshold(cfg: &Value) -> u64 {
    recovery::threshold(cfg, "dns_recovery_success_threshold").unwrap_or(1)
}

impl Health {
    fn progress(&self, threshold: u64) -> Value {
        let mut progress = Value::Null;
        for (n, kind) in GROUPS.iter().enumerate() {
            if let Some(status) = self.pending[n].status(threshold) {
                progress[*kind] = status;
            }
        }
        progress
    }

    fn plan(
        &mut self,
        cfg: &Value,
        state: &Selection,
        active: bool,
        recovery: bool,
        alive: impl Fn(&str, usize) -> bool,
    ) -> Vec<(usize, Choice)> {
        let threshold = cfg.number("dns_failover_failure_threshold", 3);
        let threshold = if threshold <= 0 { 3 } else { threshold as u64 };
        let required = recovery_threshold(cfg);
        let mut changes = Vec::new();
        for (n, kind) in GROUPS.iter().enumerate() {
            let (current, len) = if n == 0 {
                (state.boot_index, state.boot.len())
            } else {
                (state.main_index, state.main.len())
            };
            if len <= 1 {
                continue;
            }
            let check = |i| alive(kind, i);
            if active {
                let choice = choose(len, current, false, check);
                if !choice.alive && !self.down[n] {
                    log(
                        "warn",
                        &format!("DNS failover: all configured {kind} DNS servers are unavailable"),
                    )
                }
                self.down[n] = !choice.alive;
                let healthy = choice.alive && choice.index == current;
                if confirm(&mut self.failures[n], healthy, threshold) && choice.index != current {
                    changes.push((n, choice));
                }
            }
            // Never delay a confirmed failure or bypass its threshold on a
            // coincident recovery tick. Each group contributes at most once.
            if self.failures[n] > 0 || current == 0 {
                self.pending[n].reset();
            } else if recovery {
                let choice = choose(len, current, true, check);
                if self.pending[n].ready(choice.alive.then_some(choice.index), required) {
                    changes.push((n, choice));
                }
            }
        }
        changes
    }

    fn check(&mut self, cfg: &Value, state: &mut Selection, active: bool, recovery: bool) -> bool {
        let timeout = interval(cfg, "dns_check_timeout", 2);
        let changes = self.plan(cfg, state, active, recovery, |kind, i| {
            probe(cfg, kind, i, timeout)
        });
        if changes.is_empty() {
            return false;
        }
        let mut candidate = state.json();
        for &(n, c) in &changes {
            candidate[format!("{}_index", GROUPS[n])] = c.index.into()
        }
        let file = Temp(format!("{}.candidate.{}", state_file(), stamp()));
        if private_json(&file.0, &candidate).is_err()
            || !quiet(
                &env_or("PROKOP_BIN", "/usr/bin/prokop"),
                &["dns_failover_apply", &file.0],
            )
        {
            return false;
        }
        for (n, c) in changes {
            if n == 0 {
                state.boot_index = c.index
            } else {
                state.main_index = c.index
            }
            self.failures[n] = 0;
            let controller = if n == 0 {
                diagnostics::Controller::Bootstrap
            } else {
                diagnostics::Controller::Dns
            };
            controller.record(c.reason);
            log(
                "info",
                &format!(
                    "DNS failover: switched {} DNS to priority {} ({})",
                    GROUPS[n],
                    c.index + 1,
                    c.reason
                ),
            )
        }
        true
    }
}
fn process(router: &Router) -> process::Worker<'_> {
    process::Worker::new(
        router,
        "singbox/dns_failover",
        "PROKOP_DNS_FAILOVER_PID_FILE",
        "dns-failover.pid",
    )
}

// Never create or reset a selection as part of a monitor repair.
pub(super) fn monitor_running(router: &Router) -> bool {
    process(router).running("worker").is_some()
}
pub(super) fn monitor_expected(cfg: &Value) -> bool {
    Selection::load(cfg, &read_json(state_file()), true).is_ok_and(|s| s.multiple())
}
pub(super) fn resume_monitor(router: &Router) -> bool {
    !stop_requested()
        && !monitor_running(router)
        && router.settings().is_ok_and(|cfg| monitor_expected(&cfg))
        && process(router).start().is_ok()
}

fn progress_file() -> String {
    // The committed selection is part of the sing-box fingerprint.
    format!("{}.recovery", state_file())
}

pub(super) fn recovery_status(router: &Router, cfg: &Value, selection: &Value) -> Value {
    if recovery_threshold(cfg) == 1 || Selection::load(cfg, selection, true).is_err() {
        return Value::Null;
    }
    let data = read_json(progress_file());
    if data.is_object() && process(router).running("worker").as_deref() == Some(&data.s("pid")) {
        data["groups"].clone()
    } else {
        Value::Null
    }
}

fn worker(router: &Router) -> Result<()> {
    let cfg = router.settings()?;
    let mut state = Selection::load(&cfg, &read_json(state_file()), false)?;
    if !state.multiple() {
        return Ok(());
    }
    private_json(state_file(), &state.json())?;
    let active = interval(&cfg, "dns_check_interval", 10);
    let recovery = interval(&cfg, "dns_recovery_check_interval", 60);
    let start = Instant::now();
    let now = || start.elapsed().as_secs();
    let mut due = 0;
    let mut recover = recovery;
    let mut health = Health::default();
    let mut published = Value::Null;
    loop {
        let tick = now();
        if tick >= due || tick >= recover {
            let current = router.settings()?;
            if Selection::load(&current, &state.json(), true).is_err() {
                return Ok(());
            }
            let check_active = tick >= due;
            let check_recovery = tick >= recover;
            let changed = health.check(&current, &mut state, check_active, check_recovery);
            if check_active || changed {
                due = now().saturating_add(active);
            }
            if check_recovery {
                recover = now().saturating_add(recovery);
            }
            let progress = health.progress(recovery_threshold(&current));
            if progress != published {
                if progress.is_null() {
                    remove_file(progress_file());
                } else if private_json(progress_file(), &json!({"pid":my_pid(),"groups":progress}))
                    .is_err()
                {
                    continue;
                }
                published = progress;
            }
        }
        std::thread::sleep(Duration::from_secs(
            due.min(recover).saturating_sub(now()).max(1),
        ));
    }
}
pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let process = process(router);
    let a = arg(args, 1);
    let b = arg(args, 2);
    match arg(args,0){
        "start-runtime"=>{
            let cfg=router.settings()?;
            process.stop();
            remove_file(progress_file());
            if Selection::load(&cfg,&Value::Null,false)?.multiple(){process.start()?;}else{remove_file(state_file())}
        }
        "stop-runtime"=>{process.stop();remove_file(progress_file());},
        "worker"=>worker(router)?,
        "verify-state"=>verify(router,a,false)?,
        "commit-state"=>verify(router,a,true)?,
        "probe"=>require(probe(&router.settings()?,a,b.parse().unwrap_or_default(),1))?,
        "select-fixture"=>{
            let state=read_json(a);let alive=read_json(b);
            let group=if arg(args,3)=="main"{"main"}else{"bootstrap"};
            let len=state.items(&format!("{group}_servers")).len();
            let cur=state.number(&format!("{group}_index"),0) as usize;
            let c=choose(len,cur,arg(args,4)=="1",|i|matches!(&alive[i.to_string()],v if *v==true||*v==1||*v=="1"));
            println!("{}",json_text(&json!({"index":c.index,"reason":c.reason,"alive":c.alive})))
        }
        "confirmation-fixture"=>{
            let mut failures=0;
            let results:Vec<_>=(0..decimal(b).unwrap_or_default()).map(|_|confirm(&mut failures,false,decimal(a).unwrap_or_default())).collect();
            println!("{}",json_text(&json!(results)))
        }
        "verification-plan-fixture"=>{
            let [boot,main]=verification(&read_json(a),&read_json(b));
            println!("{}",json_text(&json!({"main":main,"bootstrap":boot})))
        }
        _=>return Err(Failure(1,"Usage: singbox/dns_failover <start-runtime|stop-runtime|worker|verify-state|commit-state|select-fixture|verification-plan-fixture> ...".into()))
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_healthy_dns_reply_resets_the_streak() {
        let mut n = 0;
        for (alive, confirmed) in [
            (false, false),
            (true, false),
            (false, false),
            (false, true),
            (true, false),
        ] {
            assert_eq!(confirm(&mut n, alive, 2), confirmed);
        }
        assert_eq!(n, 0);
    }
    #[test]
    fn recovery_prefers_only_higher_priority_dns() {
        let active = choose(4, 1, false, |index| index != 1);
        assert_eq!(
            (active.index, active.reason, active.alive),
            (0, "recovery", true)
        );
        let down = choose(4, 1, false, |index| index == 2);
        assert_eq!(
            (down.index, down.reason, down.alive),
            (2, "active_dead", true)
        );
        let no_better = choose(4, 2, true, |index| {
            assert!(index < 2);
            false
        });
        assert_eq!((no_better.index, no_better.alive), (2, false));
        let none = choose(4, 1, false, |_| false);
        assert_eq!(
            (none.index, none.reason, none.alive),
            (1, "all_down", false)
        );
    }

    fn on_backup() -> Selection {
        Selection {
            main: vec!["m0".into(), "m1".into(), "m2".into()],
            boot: vec!["b0".into(), "b1".into(), "b2".into()],
            kind: "udp".into(),
            detour: String::new(),
            main_index: 2,
            boot_index: 2,
        }
    }

    #[test]
    fn only_uninterrupted_recovery_of_the_same_dns_counts() {
        let cfg = json!({"dns_recovery_success_threshold":"3"});
        let state = on_backup();
        let mut health = Health::default();
        for answer in [Some(0), Some(0), None, Some(1), Some(0), Some(0)] {
            let changes = health.plan(&cfg, &state, false, true, |kind, i| {
                kind == "main" && Some(i) == answer
            });
            assert!(changes.is_empty());
            if answer.is_none() {
                assert!(health.progress(3).is_null());
            }
            // Ordinary health checks neither count nor erase recovery successes.
            assert!(health
                .plan(&cfg, &state, true, false, |_, i| i == 2)
                .is_empty());
        }
        assert_eq!(
            health.progress(3),
            json!({
                "main":{"candidate":0,"reason":"awaiting_recovery","successes":2,"threshold":3}
            })
        );
        let choices = health.plan(&cfg, &state, true, true, |_, _| true);
        assert_eq!(choices.len(), 1);
        assert_eq!((choices[0].0, choices[0].1.index), (1, 0));
        assert_eq!(health.progress(3)["bootstrap"]["successes"], 1);
        assert!(health.progress(3)["main"].is_null());
    }

    #[test]
    fn confirmed_failure_preempts_recovery_without_bypassing_either_threshold() {
        let cfg =
            json!({"dns_failover_failure_threshold":"2","dns_recovery_success_threshold":"3"});
        let state = on_backup();
        let mut health = Health::default();
        let up = |kind: &str, i| kind == "main" && i == 0;
        assert!(health.plan(&cfg, &state, true, true, up).is_empty());
        assert!(health.plan(&cfg, &state, false, true, up).is_empty());
        let choices = health.plan(&cfg, &state, true, false, up);
        assert_eq!(choices.len(), 1);
        assert_eq!((choices[0].0, choices[0].1.index), (1, 0));
        for _ in 0..4 {
            assert!(health
                .plan(&cfg, &state, true, true, |_, _| false)
                .is_empty());
        }
        assert!(health.progress(3).is_null());
    }

    #[test]
    fn simultaneous_groups_form_one_batch_and_keep_legacy_default() {
        let mut health = Health::default();
        let mut state = on_backup();
        let choices = health.plan(&json!({}), &state, true, true, |_, _| true);
        assert_eq!(choices.len(), 2);
        assert!(choices.iter().all(|(_, c)| c.index == 0));
        assert!(health.progress(1).is_null());
        let cfg = json!({"dns_recovery_success_threshold":"2"});
        assert!(health
            .plan(&cfg, &state, false, true, |_, _| true)
            .is_empty());
        let choices = health.plan(&cfg, &state, true, true, |_, _| true);
        assert_eq!(choices.len(), 2);
        state.main_index = 0;
        state.boot_index = 0;
        assert!(health
            .plan(&cfg, &state, false, true, |_, _| panic!("already primary"))
            .is_empty());
        assert!(health.progress(2).is_null());
    }
}
