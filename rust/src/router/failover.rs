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
}
impl Health {
    fn check(&mut self, cfg: &Value, state: &mut Selection, recovery: bool) -> bool {
        let timeout = interval(cfg, "dns_check_timeout", 2);
        let threshold = cfg.number("dns_failover_failure_threshold", 3);
        let threshold = if threshold <= 0 { 3 } else { threshold as u64 };
        let mut changes = Vec::new();
        for (n, kind) in GROUPS.iter().enumerate() {
            let (current, len) = if n == 0 {
                (state.boot_index, state.boot.len())
            } else {
                (state.main_index, state.main.len())
            };
            // Recovery only looks for a higher-priority server. A coincident
            // recovery tick must not bypass the consecutive-failure threshold.
            if len <= 1 || recovery && current == 0 {
                continue;
            }
            let choice = choose(len, current, recovery, |i| probe(cfg, kind, i, timeout));
            if !recovery {
                if !choice.alive && !self.down[n] {
                    log(
                        "warn",
                        &format!("DNS failover: all configured {kind} DNS servers are unavailable"),
                    )
                }
                self.down[n] = !choice.alive;
                if !confirm(
                    &mut self.failures[n],
                    choice.alive && choice.index == current,
                    threshold,
                ) {
                    continue;
                }
            }
            if choice.index != current {
                changes.push((n, choice))
            }
        }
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
    loop {
        let tick = now();
        if tick >= due || tick >= recover {
            let current = router.settings()?;
            if Selection::load(&current, &state.json(), true).is_err() {
                return Ok(());
            }
            if tick >= due {
                health.check(&current, &mut state, false);
                due = now().saturating_add(active);
            }
            if tick >= recover {
                if health.check(&current, &mut state, true) {
                    health.failures = [0, 0];
                    due = now().saturating_add(active);
                }
                recover = now().saturating_add(recovery);
            }
        }
        std::thread::sleep(Duration::from_secs(
            due.min(recover).saturating_sub(now()).max(1),
        ));
    }
}
pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let process = process::Worker::new(
        router,
        "singbox/dns_failover",
        "PROKOP_DNS_FAILOVER_UC",
        "PROKOP_DNS_FAILOVER_PID_FILE",
        "dns-failover.pid",
    );
    let a = arg(args, 1);
    let b = arg(args, 2);
    match arg(args,0){
        "start-runtime"=>{
            let cfg=router.settings()?;
            process.stop();
            if Selection::load(&cfg,&Value::Null,false)?.multiple(){process.start()?;}else{remove_file(state_file())}
        }
        "stop-runtime"=>process.stop(),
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
        _=>return Err(Failure(1,"Usage: singbox/dns_failover.uc <start-runtime|stop-runtime|worker|verify-state|commit-state|select-fixture|verification-plan-fixture> ...".into()))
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
}
