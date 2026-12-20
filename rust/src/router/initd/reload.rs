//! A queued reload is an acknowledgement, not a completed service change.
use super::*;

fn reason() -> String {
    env_or("PROKOP_CONFIG_CHANGE_REASON", "on_config_change")
}
fn sync_file() -> String {
    runtime_file("PROKOP_SERVICE_TRIGGER_SYNC_FILE", "service-triggers.sync")
}
fn sync(path: &str) -> bool {
    let Ok(data) = fs::read_to_string(path) else {
        return false;
    };
    remove_file(path);
    data.split('\n').next() == Some("1")
}
fn guard(file: &str, config: &str, time: Option<&&str>) -> bool {
    let raw = read(file);
    let mut lines = raw.split('\n');
    let Some(written) = lines.next().and_then(decimal) else {
        return false;
    };
    let Some(current) = time.map_or_else(|| Some(now().as_secs()), |t| decimal(t)) else {
        return true;
    };
    if current.saturating_sub(written) > 30 {
        return false;
    }
    lines
        .next()
        .is_some_and(|s| !s.is_empty() && hash_file(config).as_deref() == Some(s))
}
fn skip(source: &str, file: &str, config: &str, expected: &str, time: Option<&&str>) -> bool {
    if source != expected || !exists(file) {
        return false;
    }
    let matches = guard(file, config, time);
    remove_file(file);
    matches
}
fn triggers(s: &Value) {
    let delay = s.s("badwan_reload_delay");
    let delay = delay.trim();
    let delay = if delay.len() <= 9 && decimal(delay).is_some() {
        delay
    } else {
        "2000"
    };
    let init = service_init();
    println!(
        "delay\t2000\nconfig\tconfig.change\t{}\t{init}\treload\t{}",
        uci::package(),
        reason()
    );
    println!("delay\t{delay}\ninterface\tinterface.*.up\twan\t{init}\thandle_wan_up\t");
    if s.s("enable_badwan_interface_monitoring") == "1" {
        for iface in s
            .s("badwan_monitored_interfaces")
            .split_ascii_whitespace()
            .filter(|s| *s != "wan")
        {
            println!("interface\tinterface.*.up\t{iface}\t{init}\treload\tbadwan_interface_up");
        }
    }
}

enum Plan {
    Run(String),
    Skip,
    Stopped,
    Queued,
}
impl Init<'_> {
    fn queue(&self, source: &str) -> Plan {
        let _ = state::mark_pending(
            &self.pending,
            if source.is_empty() {
                "reload_busy"
            } else {
                source
            },
        );
        Plan::Queued
    }
    fn reload_begin(&self, source: &str, owner: &str, fixture: &[&str]) -> Plan {
        let guard = env_or(
            "PROKOP_INTERNAL_CONFIG_TRIGGER_GUARD",
            "/var/run/prokop.internal-config-change",
        );
        if skip(source, &guard, &config_file(), &reason(), None) {
            return Plan::Skip;
        }
        let status = std::cell::OnceCell::new();
        let running =
            || *status.get_or_init(|| fixture.first().map_or_else(|| self.running(), |s| yes(s)));
        if (stop_requested() || !exists(explicit())) && !running() {
            let why = if stop_requested() {
                "Prokop was stopped; only a start brings its runtime back"
            } else {
                "Prokop was not started since boot; only a start starts it"
            };
            log("info", &format!("Reload '{source}' skipped: {why}"));
            silent(
                &mut self
                    .router
                    .module("killswitch/runtime", &["follow-stopped-config", source]),
            );
            return Plan::Stopped;
        }
        // Reading the job also retires stale UI owners, even on a busy lock.
        let active = {
            fixture.get(2).map_or_else(
                || !self.job(&["active-service-action"]).is_empty(),
                |s| !s.is_empty(),
            )
        };
        if source == "pending" {
            if !tracked() && active {
                return self.queue(source);
            }
        } else if source == reason() && !running() {
            return if active {
                self.queue(source)
            } else {
                Plan::Skip
            };
        }
        if list_running(self.router) || !lock::acquire(&self.lock, owner) {
            if source != "pending" && stop_requested() {
                log("info",&format!("Reload '{source}' not queued: Prokop is being stopped; only a start brings its runtime back"));
                return Plan::Stopped;
            }
            return self.queue(source);
        }
        remove_file(sync_file());
        Plan::Run(self.begin("reload", "initd", owner))
    }
    fn reload_finish(&self, source: &str, job: &str, code: u8, owner: &str) -> bool {
        self.finish("reload", job, &code.to_string());
        let refresh = code == 0 && source == reason() && sync(&sync_file());
        lock::release(&self.lock, owner);
        self.apply_pending();
        refresh
    }
    fn reload_service(&self, source: &str, owner: &str) -> u8 {
        let acknowledge = matches!(source, "config-restore" | "autotune" | "direct-proxy");
        let stop = acknowledge || tracked();
        let plan = self.reload_begin(source, owner, &[]);
        let Plan::Run(job) = plan else {
            if matches!(plan, Plan::Stopped) {
                if stop {
                    println!("stopped");
                }
            } else if acknowledge
                || source == "list-content"
                || (tracked() && matches!(plan, Plan::Queued))
            {
                println!("queued");
            }
            return 0;
        };
        let code = execute(
            command(&self.bin, &["reload", source])
                .env("PROKOP_UI_ACTION_TRACKED", "1")
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        );
        let refresh = self.reload_finish(source, &job, code, owner);
        if code == 0 && stop && (stop_requested() || !exists(explicit())) && !self.running() {
            println!("stopped");
        } else if refresh {
            println!("sync");
        }
        code
    }
}
pub(super) fn action(init: &Init<'_>, args: &[&str]) -> Result<u8> {
    let mode = arg(args, 0);
    let a = arg(args, 1);
    let b = arg(args, 2);
    let c = arg(args, 3);
    let owner = field_or(args, 2, &init.owner);
    let expected = reason();
    let ok = match mode {
        "reload-service" => return Ok(init.reload_service(a, owner)),
        "reload-release" => {
            lock::release(&init.lock, a);
            true
        }
        "reload-begin" | "reload-begin-fixture" => {
            let fixture = mode.ends_with("-fixture");
            let plan = init.reload_begin(
                a,
                if fixture {
                    field_or(args, 2, "0")
                } else {
                    owner
                },
                if fixture {
                    args.get(3..).unwrap_or_default()
                } else {
                    &[]
                },
            );
            if let Plan::Run(job) = plan {
                assign("RELOAD_ACTION", "run");
                assign("UI_JOB_ID", &job);
                true
            } else {
                assign("RELOAD_ACTION", "skip");
                !fixture
            }
        }
        "reload-finish" => {
            let code = status(c);
            let refresh = init.reload_finish(a, b, code, arg(args, 4));
            assign("SYNC_SERVICE_TRIGGERS", bit(refresh));
            return Ok(code);
        }
        "trigger-plan" => {
            triggers(&init.router.settings()?);
            true
        }
        "trigger-plan-fixture" => {
            triggers(&read_json(a)["settings"]);
            true
        }
        "initd-service-trigger-sync-requested" => sync(a),
        "initd-guard-matches-current-config" => guard(a, b, args.get(3)),
        "initd-should-skip-internal-config-reload" => {
            skip(a, b, c, field_or(args, 4, &expected), args.get(5))
        }
        "initd-should-restore-dnsmasq-on-start-fixture" => a != "triggered" && b == "0",
        "initd-should-ignore-config-change-reload" => a == field_or(args, 2, &expected) && !yes(c),
        "initd-should-queue-config-change-reload" => {
            a == field_or(args, 2, &expected) && !yes(c) && !arg(args, 4).is_empty()
        }
        "initd-should-sync-service-triggers" => a == field_or(args, 2, &expected) && sync(c),
        _ => return Err(Failure(1, "Usage: service/initd.uc <operation> ...".into())),
    };
    Ok(u8::from(!ok))
}
