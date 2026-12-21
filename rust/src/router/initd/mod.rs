//! rc.common/procd supply the trigger and job owner. Rust owns scheduling,
//! lock handoff, cancellation and reporting the final backend status.
use super::*;
use std::time::Instant;
mod rc;
mod reload;
mod retry;

struct Init<'a> {
    router: &'a Router,
    bin: String,
    owner: String,
    lock: String,
    pending: String,
}
fn explicit() -> String {
    runtime_file("PROKOP_EXPLICIT_START_FILE", "start.explicit")
}
fn stop_value() -> String {
    match fs::read_to_string(stop_file()) {
        Ok(s) => s
            .split('\n')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("requested")
            .into(),
        Err(_) => String::new(),
    }
}
fn mark_start() -> bool {
    replace(
        Path::new(&explicit()),
        format!("{}\n", stamp()).as_bytes(),
        0o600,
    )
    .is_ok()
}
fn tracked() -> bool {
    env_or("PROKOP_UI_ACTION_TRACKED", "0") == "1"
}
fn enabled() -> bool {
    Path::new(&env_or("PROKOP_RC_D_DIR", "/etc/rc.d"))
        .join(format!("S99{}", env_or("PROKOP_SERVICE_NAME", "prokop")))
        .exists()
}
fn assign(name: &str, s: &str) {
    println!("INITD_{name}={}", quoted(s));
}
fn status(s: &str) -> u8 {
    s.parse().unwrap_or_default()
}
fn wait(dir: &str, owner: &str, timeout: u64) -> bool {
    let start = Instant::now();
    while !lock::acquire(dir, owner) {
        if start.elapsed().as_secs() >= timeout {
            return false;
        }
        pause();
    }
    true
}
fn start_wait() -> u64 {
    number_env("PROKOP_START_RUNTIME_LOCK_WAIT_SECONDS", 30)
}
impl Init<'_> {
    fn running(&self) -> bool {
        serde_json::from_str::<Value>(&output(&self.bin, &["get_status"]))
            .is_ok_and(|v| v.on("running"))
    }
    fn restore(&self) -> u8 {
        if self.router.has_module("dns/apply") {
            execute(&mut self.router.module("dns/apply", &["failsafe-restore"]))
        } else {
            0
        }
    }
    fn ui(&self) -> bool {
        self.router.has_module("service/ui")
    }
    fn job(&self, args: &[&str]) -> String {
        if !self.ui() {
            return String::new();
        }
        capture(&mut self.router.module("service/ui", args))
            .unwrap_or_default()
            .trim()
            .into()
    }
    fn begin(&self, action: &str, source: &str, pid: &str) -> String {
        if tracked() {
            return String::new();
        }
        let job = self.job(&["service-action-begin-if-idle", action, source]);
        if !job.is_empty() {
            execute(&mut self.router.module(
                "service/ui",
                &[
                    "service-action-update-pid",
                    &job,
                    if pid.is_empty() { &self.owner } else { pid },
                ],
            ));
        }
        job
    }
    fn finish(&self, action: &str, job: &str, status: &str) -> u8 {
        if job.is_empty() || !self.ui() {
            0
        } else {
            execute(&mut self.router.module(
                "service/ui",
                &["service-action-finish-after-command", action, job, status],
            ))
        }
    }
    fn plan(&self, action: &str, pid: &str, ok: Option<bool>, print: bool) -> Option<String> {
        let job = self.begin(action, "initd", pid);
        let valid = ok.unwrap_or_else(|| executable(&self.bin));
        if !valid {
            self.restore();
            self.finish(action, &job, "1");
        }
        if print {
            assign("UI_JOB_ID", &job);
            assign("BIN_OK", bit(valid));
        }
        valid.then_some(job)
    }
    fn apply_pending(&self) {
        if exists(&self.pending) && self.job(&["active-service-action"]).is_empty() {
            let _ = state::handoff(&self.pending, &service_init());
        }
    }
    fn complete(&self, reason: &str, owner: &str, code: u8) {
        if code == 0 {
            retry::drop_retry(0);
        }
        lock::release(&self.lock, owner);
        retry::finished(reason, code, stop_requested());
        if code == 0 {
            self.apply_pending();
        } else {
            retry::failed_start(reason, code);
        }
    }
    fn start(&self, reason: &str, owner: &str) -> u8 {
        println!("Start Prokop");
        if let Some(legacy) = legacy_reason() {
            let message=format!("Prokop start refused: Forkop is still active ({legacy}). Run the Prokop installer to migrate: {}",installer());
            log("error", &message);
            eprintln!("{message}");
            retry::finished(reason, 1, false);
            return 1;
        }
        let before = match reason {
            "triggered" => String::new(),
            "deferred" => {
                let Some(previous) = retry::deferred() else {
                    return 0;
                };
                previous
            }
            _ => {
                let after = retry::after_stop();
                if after.is_empty() {
                    stop_value()
                } else {
                    after
                }
            }
        };
        let overtaken = || stop_requested() && stop_value() != before;
        if !overtaken() {
            mark_start();
        }
        let locked = wait(&self.lock, owner, start_wait());
        if overtaken() {
            if locked {
                lock::release(&self.lock, owner);
            }
            log(
                "info",
                "Prokop start skipped: a stop was requested after it",
            );
            retry::finished(reason, 1, true);
            return 1;
        }
        if reason == "deferred" && retry::deferred().is_none() {
            if locked {
                lock::release(&self.lock, owner);
            }
            return 0;
        }
        if !locked {
            return retry::defer(reason, &before, start_wait());
        }
        if reason == "deferred" {
            log(
                "info",
                "Running the deferred Prokop start: the runtime lock was released",
            );
        }
        mark_start();
        remove_file(stop_file());
        let Some(job) = self.plan("start", owner, None, false) else {
            lock::release(&self.lock, owner);
            retry::finished(reason, 1, false);
            return 1;
        };
        let code = execute(&mut command(&self.bin, &["start"]));
        self.complete(reason, owner, code);
        self.finish("start", &job, &code.to_string());
        code
    }
    fn restart_applies(&self) -> bool {
        !legacy_active() && executable(&self.bin) && self.running()
    }
    fn restart(&self, reason: &str, owner: &str) -> u8 {
        let locked = wait(&self.lock, owner, start_wait());
        if !locked || !self.restart_applies() {
            if locked {
                lock::release(&self.lock, owner);
            }
            quiet(&service_init(), &["stop"]);
            let mut cmd = command(&service_init(), &["start"]);
            if !reason.is_empty() {
                cmd.arg(reason);
            }
            return execute(&mut cmd);
        }
        mark_start();
        remove_file(stop_file());
        let job = self.begin("restart", "initd", owner);
        let code = execute(&mut command(&self.bin, &["restart"]));
        if code != 0 && self.running() {
            lock::release(&self.lock, owner);
            retry::finished(reason, code, false);
        } else {
            self.complete(reason, owner, code);
        }
        self.finish("restart", &job, &code.to_string());
        code
    }
    fn start_and_wait(&self, args: &[&str]) -> u8 {
        let action = arg(args, 1);
        if !matches!(action, "start" | "restart") {
            return 2;
        }
        let max = number_env("PROKOP_START_WAIT_TIMEOUT_SECONDS", 300);
        let timeout = decimal(arg(args, 3)).unwrap_or(max);
        for path in retry::result_files() {
            if fs::symlink_metadata(&path).is_ok_and(|m| {
                m.is_file()
                    && m.modified()
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|n| n.as_secs() > max)
            }) {
                remove_file(path);
            }
        }
        let t = now();
        let id = format!("{}.{}.{:09}", self.owner, t.as_secs(), t.subsec_nanos());
        let path = retry::result_path(&id);
        let mut cmd = command(&service_init(), &[action]);
        if !arg(args, 2).is_empty() {
            cmd.arg(arg(args, 2));
        }
        let rc = execute(
            cmd.env("PROKOP_START_REQUEST", id)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        );
        let start = Instant::now();
        let mut reported = false;
        let code = loop {
            let body = read(&path);
            let result = body.trim().strip_prefix("status=").unwrap_or_default();
            if rc != 0 {
                break rc;
            }
            if let Ok(code) = result.parse::<u8>() {
                break code;
            }
            let deferred = result == "deferred";
            if start.elapsed().as_secs() >= timeout {
                let note = if deferred {
                    "was deferred for the runtime lock and did not run"
                } else {
                    "did not report its result"
                };
                log(
                    "warn",
                    &format!("Prokop {action} {note} within {timeout} s"),
                );
                println!("pending");
                break 1;
            }
            if deferred && !reported {
                let job = arg(args, 4);
                if !job.is_empty() && self.ui() {
                    silent(
                        &mut self
                            .router
                            .module("service/ui", &["service-action-deferred", job]),
                    );
                }
                reported = true;
            }
            pause();
        };
        remove_file(path);
        if code != 0 {
            return code;
        }
        let settle = number_env("PROKOP_START_SETTLE_SECONDS", 30);
        let started = Instant::now();
        while !self.running() {
            if started.elapsed().as_secs() >= settle {
                return 1;
            }
            pause();
        }
        0
    }
    fn stop_finish(&self, job: &str, code: u8) -> u8 {
        if !matches!(code, 0 | 2) {
            self.restore();
        }
        self.finish("stop", job, &code.to_string());
        code
    }
    fn stop(&self, pid: &str) -> u8 {
        let previous = fs::read(stop_file()).ok();
        let started = fs::read(explicit()).ok();
        retry::mark_stop();
        retry::drop_retry(1);
        let Some(job) = self.plan("stop", pid, None, false) else {
            return 1;
        };
        let timeout = number_env("PROKOP_STOP_RUNTIME_LOCK_WAIT_SECONDS", 30);
        let locked = wait(&self.lock, &self.owner, timeout);
        let mut cmd = command(&self.bin, &["stop"]);
        if !locked {
            log("warn",&format!("Prokop stop did not get the runtime lock within {timeout} s; stopping without it, the work that holds it will not start the runtime again"));
            cmd.env("PROKOP_RELOAD_LOCK_WAIVED", "1");
        }
        retry::drop_retry(1);
        let code = execute(&mut cmd);
        if code == 2 {
            if let Some(data) = previous {
                let _ = replace(Path::new(&stop_file()), &data, 0o600);
            } else {
                remove_file(stop_file());
            }
            if let Some(data) = started {
                let _ = replace(Path::new(&explicit()), &data, 0o600);
            }
        }
        if locked {
            lock::release(&self.lock, &self.owner);
        }
        self.stop_finish(&job, code)
    }
}

pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let init = Init {
        router,
        bin: env_or("PROKOP_BIN", "/usr/bin/prokop"),
        owner: my_pid(),
        lock: reload_dir(),
        pending: runtime_file("PROKOP_PENDING_RELOAD_FILE", "reload.pending"),
    };
    let mode = arg(args, 0);
    let a = arg(args, 1);
    let b = arg(args, 2);
    let c = arg(args, 3);
    let owner = field_or(args, 2, &init.owner);
    let ok = match mode {
        "clock-marker" => return rc::clock(a, b),
        "links" => return rc::links(a),
        "package-action" => rc::package_action(a),
        "restore-dnsmasq-failsafe" => return Ok(init.restore()),
        "runtime-running" => init.running(),
        "status-service" => {
            let running = init.running();
            println!("{}", if running { "running" } else { "not running" });
            running
        }
        "retry-start-on-wan-up" | "handle-wan-up" => {
            return retry::wan(&init, mode == "handle-wan-up")
        }
        "retry-start-on-wan-up-action" | "wan-up-action" => {
            let monitor = mode == "wan-up-action";
            println!(
                "{}",
                retry::action(
                    yes(a),
                    yes(b),
                    yes(c),
                    monitor && yes(arg(args, 4)),
                    yes(arg(args, if monitor { 5 } else { 4 }))
                )
            );
            true
        }
        "service-enabled" => enabled(),
        "mark-start-retry" => retry::mark(
            field_or(args, 1, &retry::retry()),
            field_or(args, 2, "start_failed"),
            c,
        ),
        "start-retry-attempts" => {
            println!("{}", retry::attempts(field_or(args, 1, &retry::retry())));
            true
        }
        "start-retry-delay" => {
            println!("{}", retry::delay(decimal(a).unwrap_or_default()));
            true
        }
        "clear-start-retry" => {
            remove_file(field_or(args, 1, &retry::retry()));
            true
        }
        "start-retry-pending" => exists(field_or(args, 1, &retry::retry())),
        "start-failure-blocks-retry" => exists(field_or(args, 1, &retry::failure())),
        "start-retry-timer" => retry::timer(a, b),
        "schedule-start-retry" => retry::schedule(
            field_or(args, 1, &retry::pidfile()),
            field_or(args, 2, &env_or("PROKOP_START_RETRY_DELAY_SECONDS", "30")),
        ),
        "cancel-scheduled-start-retry" => {
            if retry::deferred().is_none() {
                retry::cancel(field_or(args, 1, &retry::pidfile()));
            }
            true
        }
        "deferred-start-pending" => retry::deferred().is_some() && !retry::stopped(),
        "mark-explicit-start" => (a == "if-running" && !init.running()) || mark_start(),
        "own-stop-request" => {
            if retry::user_stop() {
                return Ok(3);
            }
            println!("{}", stop_value());
            true
        }
        "clear-explicit-start" => {
            remove_file(explicit());
            true
        }
        "begin-action" => {
            let job = init.begin(a, field_or(args, 2, "initd"), c);
            if !job.is_empty() {
                println!("{job}");
            }
            true
        }
        "finish-action" => return Ok(init.finish(a, b, c)),
        "start-plan" => {
            init.plan("start", b, None, true);
            true
        }
        "start-plan-fixture" => {
            init.plan(
                "start",
                field_or(args, 5, "0"),
                Some(args.get(6).is_none_or(|v| yes(v))),
                true,
            );
            true
        }
        "start-service" => return Ok(init.start(a, owner)),
        "start-and-wait" => return Ok(init.start_and_wait(args)),
        "restart-plan" => {
            if live(&mut router.module("service/state", &["foreign-sing-box-present"])) {
                let reason = "Refusing to restart with an unmanaged sing-box process";
                log("warn", reason);
                return Err(invalid(reason));
            }
            let restart = env_or("PKG_ROOT", "").is_empty()
                && env_or("APK_SCRIPT", "").is_empty()
                && init.restart_applies();
            println!("{}", if restart { "restart" } else { "cycle" });
            true
        }
        "restart-applies" => init.restart_applies(),
        "restart-service" => return Ok(init.restart(a, owner)),
        "restart-blocked" => {
            let foreign = live(&mut router.module("service/state", &["foreign-sing-box-present"]));
            if foreign {
                log("fatal","Refusing Prokop restart: a sing-box process that Prokop does not own is running, so Prokop could not start again after its stop");
            }
            foreign
        }
        "stop-plan" => {
            init.plan("stop", a, None, true);
            true
        }
        "stop-plan-fixture" => {
            init.plan(
                "stop",
                field_or(args, 1, "0"),
                Some(args.get(2).is_none_or(|v| yes(v))),
                true,
            );
            true
        }
        "stop-finish" => return Ok(init.stop_finish(a, status(b))),
        "stop-service" => return Ok(init.stop(a)),
        _ => return reload::action(&init, args),
    };
    Ok(u8::from(!ok))
}
