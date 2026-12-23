//! Serialize job creation, then hand ownership to a detached worker. A
//! fast worker must not finish before the parent has published its PID.
use super::*;
use std::time::Instant;
// A status probe may outlive a job that was already finished or cleared.
fn pending_job(path: &Path, action: &str) -> bool {
    let current = read_json(path);
    current["running"] == true && current["action"] == action
}
fn latency_lock() -> String {
    env_or(
        "PROKOP_LATENCY_TEST_LOCK_DIR",
        "/var/run/prokop/automatic-latency-test.lock",
    )
}
fn timeout() -> String {
    env_or("PROKOP_UI_SERVICE_ACTION_TIMEOUT_SECONDS", "120")
}
fn method(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "group" => ("get_group_latency", "10000"),
        "proxy_list" => ("get_proxy_latencies", "5000"),
        _ => ("get_proxy_latency", "5000"),
    }
}
// rc.common can leave descendants running. A pipe stays open until
// the last descendant exits, so read the command result from a private
// regular file as soon as the actual service command returns.
fn run_job(command: &mut Command) -> (i64, String) {
    let path = env::temp_dir().join(format!("prokop-action-{}.out", stamp()));
    let Ok(file) = OpenOptions::new()
        .mode(0o600)
        .write(true)
        .create_new(true)
        .open(&path)
    else {
        return (1, String::new());
    };
    let status = execute(command.stdout(file).stderr(Stdio::null()));
    let out = read(&path);
    remove_file(path);
    (i64::from(status), out)
}

impl Ui<'_> {
    pub(super) fn begin(&self, action: &str, source: &str) -> std::result::Result<String, u8> {
        if !valid_action(action) {
            return Err(1);
        }
        self.ensure();
        let lock = directory(
            "PROKOP_UI_SERVICE_ACTION_LOCK_DIR",
            &self.root,
            "service-actions.lock",
        );
        if !lock::acquire(&lock, &my_pid()) {
            return Err(2);
        }
        let result = if !active(&self.scan()["service"]).is_empty() {
            Err(2)
        } else {
            let id = job_id();
            if self.path(SERVICE, &id).is_some_and(|path| {
                private_json(path, &service_job(action, source, seconds())).is_ok()
            }) {
                Ok(id)
            } else {
                Err(1)
            }
        };
        lock::release(lock, &my_pid());
        result
    }
    fn launch(&self, path: &Path, args: &[&str]) -> bool {
        let mut command = self.module(UI, args);
        command
            .env("PROKOP_CONFIG_NAME", uci::package())
            .env("PROKOP_LIB", self.router.modules())
            .env("PROKOP_BIN", env_or("PROKOP_BIN", "/usr/bin/prokop"))
            .env("PROKOP_SERVICE_INIT", service_init())
            .env(
                "PROKOP_SERVICE_NAME",
                env_or("PROKOP_SERVICE_NAME", "prokop"),
            )
            .env("PROKOP_UI_STATE_DIR", &self.root)
            .env("PROKOP_UI_SERVICE_ACTION_DIR", &self.dirs[SERVICE])
            .env("PROKOP_UI_LATENCY_ACTION_DIR", &self.dirs[LATENCY])
            .env("PROKOP_UI_COMPONENT_ACTION_DIR", &self.dirs[COMPONENT])
            .env("PROKOP_UI_SUBSCRIPTION_ACTION_DIR", &self.dirs[3])
            .env("PROKOP_PENDING_RELOAD_FILE", ui_pending());
        launch(path, command)
    }
    fn start_job(&self, action: &str, source: &str, reason: &str) -> Option<String> {
        let id = self.begin(action, source).ok()?;
        let path = self.path(SERVICE, &id)?;
        if self.launch(
            &path,
            &[
                "service-action-worker",
                &path.to_string_lossy(),
                action,
                &id,
                reason,
            ],
        ) {
            Some(id)
        } else {
            finish(
                &path,
                false,
                "Failed to write service action worker pid",
                "1",
                "",
            );
            None
        }
    }
    fn run_pending(&self, action: &str, success: bool) {
        if !matches!(action, "start" | "restart" | "reload") {
            return;
        }
        if !success && (action != "reload" || stop_requested() || !exists(explicit())) {
            return;
        }
        if !self.state(&["consume-pending-reload", &ui_pending()]) {
            return;
        }
        log("info", "Applying pending Prokop reload");
        if self.start_job("reload", "initd", "pending").is_none() {
            self.state(&["mark-pending-reload", &ui_pending(), "pending"]);
        }
    }
    fn complete(&self, path: &Path, action: &str, code: i64, detail: &str, reason: &str) {
        if pending_job(path, action)
            && finish(
                path,
                code == 0,
                &format!("Service {action} {detail}"),
                &code.to_string(),
                reason,
            )
        {
            self.run_pending(action, code == 0)
        }
    }
    pub(super) fn wait_for(&self, path: &Path, action: &str) {
        let limit = number_env("PROKOP_UI_SERVICE_ACTION_TIMEOUT_SECONDS", 120);
        let settle = number_env("PROKOP_UI_SERVICE_ACTION_SETTLE_SECONDS", 2);
        let start = Instant::now();
        let mut stable = 0;
        loop {
            if !pending_job(path, action) {
                return;
            }
            if self.running() == (action != "stop") {
                stable += 1;
                if stable >= settle {
                    self.complete(path, action, 0, "completed", "");
                    return;
                }
            } else {
                stable = 0
            }
            if start.elapsed().as_secs() >= limit {
                break;
            }
            pause();
        }
        self.complete(path, action, 1, "did not reach expected state", "failure")
    }
    pub(super) fn after(&self, action: &str, id: &str, status: i64, waiter: bool, token: &str) {
        let Some(path) = self.path(SERVICE, id).filter(|p| p.exists()) else {
            return;
        };
        if status != 0 {
            self.complete(&path, action, status, "failed", "");
            return;
        }
        if action == "reload" {
            let queued = token == "queued";
            if queued
                || token == "stopped"
                || ((stop_requested() || !exists(explicit())) && !self.running())
            {
                let outcome = if queued { "queued" } else { "stopped" };
                let message = if queued {
                    "Service reload queued: it runs after the operation in progress"
                } else {
                    "Service reload skipped: Prokop is stopped; the configuration applies when it is started"
                };
                let mut job = finished(&path, !queued, message, "0", seconds(), outcome);
                job["outcome"] = outcome.into();
                if private_json(&path, &job).is_ok()
                    && queued
                    && !lock::busy(reload_dir())
                    && !list_running(self.router)
                {
                    self.run_pending("reload", true)
                }
                return;
            }
        }
        if !matches!(action, "start" | "restart") && !status::enabled() && !self.running() {
            self.complete(&path, action, 0, "completed", "");
            return;
        }
        if waiter {
            if !self.launch(
                &path,
                &[
                    "service-action-wait-worker",
                    &path.to_string_lossy(),
                    action,
                    id,
                ],
            ) {
                self.complete(
                    &path,
                    action,
                    1,
                    "could not start the status worker",
                    "failure",
                )
            }
        } else {
            self.wait_for(&path, action)
        }
    }
    pub(super) fn worker(&self, path: &Path, action: &str, id: &str, reason: &str) {
        if !valid_action(action) || self.path(SERVICE, id).as_deref() != Some(path) {
            return;
        }
        if matches!(action, "start" | "restart") {
            let limit = timeout();
            let (status, out) = run_job(
                self.module(
                    "service/initd",
                    &["start-and-wait", action, reason, &limit, id],
                )
                .env("PROKOP_UI_ACTION_TRACKED", "1"),
            );
            if status != 0 && out.lines().any(|s| s == "pending") && path.exists() {
                self.complete(path,action,status,&format!("did not finish within {limit} s and is still pending; see the Prokop log for its outcome"),"timeout");
            } else {
                self.after(action, id, status, false, "")
            }
        } else {
            let mut cmd = command(&service_init(), &[action]);
            if !reason.is_empty() {
                cmd.arg(reason);
            }
            cmd.env("PROKOP_UI_ACTION_TRACKED", "1");
            let (status, out) = if action == "reload" {
                run_job(&mut cmd)
            } else {
                (
                    i64::from(execute(cmd.stdout(Stdio::null()).stderr(Stdio::null()))),
                    String::new(),
                )
            };
            let token = out
                .lines()
                .rev()
                .map(str::trim)
                .find(|&s| matches!(s, "queued" | "stopped"))
                .unwrap_or_default();
            self.after(action, id, status, false, token)
        }
    }
    pub(super) fn start_async(&self, action: &str) -> u8 {
        if !valid_action(action) {
            return error("Invalid service action", "invalid_input");
        }
        if matches!(action, "start" | "restart") && self.starting() {
            return error("Prokop startup is still in progress", "startup_in_progress");
        }
        match self.start_job(action, "ui", "") {
            Some(id) => response(true, &id, &format!("Service {action} started"), ""),
            None if !active_at(&self.dirs[SERVICE]).is_empty() => {
                error("Another service action is already running", "busy")
            }
            None => error("Failed to write service action worker pid", ""),
        }
    }
    pub(super) fn latency_worker(&self, path: &Path, kind: &str, tag: &str, limit: &str) {
        if !self.state(&["acquire-runtime-dir-lock", &latency_lock(), &my_pid()]) {
            finish(
                path,
                false,
                "Another latency test is already running",
                "1",
                "busy",
            );
            return;
        }
        let mut cmd = command(
            &env_or("PROKOP_BIN", "/usr/bin/prokop"),
            &["clash_api", method(kind).0, tag, limit],
        );
        if kind == "proxy_list" {
            cmd.arg(path);
        }
        let (code, out) = run_job(&mut cmd);
        self.state(&["release-runtime-dir-lock", &latency_lock(), &my_pid()]);
        if code == 0 {
            finish(path, true, "Latency test completed", "0", "");
            return;
        }
        let answer: Value = serde_json::from_str(&out).unwrap_or_default();
        let error = answer.s("error");
        let reason = if error.bytes().all(|c| c.is_ascii_lowercase() || c == b'_') {
            &error
        } else {
            "failure"
        };
        finish(
            path,
            false,
            "Latency test failed",
            &code.to_string(),
            reason,
        );
    }
    pub(super) fn latency_async(&self, kind: &str, section: &str, tag: &str, limit: &str) -> u8 {
        if !valid_test(kind) {
            return error("Invalid latency test type", "invalid_input");
        }
        if tag.is_empty() {
            return error("Latency test tag is required", "invalid_input");
        }
        if lock::busy(latency_lock()) {
            return error("Another latency test is already running", "busy");
        }
        self.ensure();
        let id = job_id();
        let Some(path) = self.path(LATENCY, &id) else {
            return error("Failed to write latency test state", "");
        };
        if private_json(&path, &latency_job(kind, section, tag, seconds(), true)).is_err() {
            return error("Failed to write latency test state", "");
        }
        let limit = if limit.is_empty() {
            method(kind).1
        } else {
            limit
        };
        if !self.launch(
            &path,
            &["latency-worker", &path.to_string_lossy(), kind, tag, limit],
        ) {
            finish(
                &path,
                false,
                "Failed to write latency test worker pid",
                "1",
                "",
            );
            return error("Failed to write latency test worker pid", "");
        }
        response(true, &id, "Latency test started", "")
    }
}

const WORKER_GATE: &str = "PROKOP_WORKER_GATE";

// A failed PID publication closes the pipe without granting permission.
// Only a worker for this exact job can consume the one-shot gate. Older
// direct invocations without a gate retain their original stdin contract.
pub(in crate::router) fn ready(module: &str, args: &[&str]) -> bool {
    if !matches!(module, "service/ui" | "components/updates")
        || !arg(args, 0).ends_with("-worker")
        || env::var_os(WORKER_GATE).as_deref() != Some(std::ffi::OsStr::new(arg(args, 1)))
    {
        return true;
    }
    use std::io::Read;
    let mut gate = [0u8; 6];
    io::stdin().read_exact(&mut gate).is_ok() && gate == *b"ready\n"
}

pub(in crate::router) fn launch(path: &Path, mut child: Command) -> bool {
    detach(&mut child);
    child.env(WORKER_GATE, path);
    let Ok(mut child) = child.stdin(Stdio::piped()).spawn() else {
        return false;
    };
    if set_pid(path, &child.id().to_string())
        && child
            .stdin
            .take()
            .is_some_and(|mut pipe| pipe.write_all(b"ready\n").is_ok())
    {
        return true;
    }
    drop(child.stdin.take());
    let _ = child.wait();
    false
}
