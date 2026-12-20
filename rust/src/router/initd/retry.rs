//! An explicit stop cancels automatic recovery. A deferred manual start,
//! on the other hand, remembers the exact stop request that preceded it.
use super::*;

pub(super) fn retry() -> String {
    runtime_file("PROKOP_START_RETRY_FILE", "start.retry")
}
pub(super) fn pidfile() -> String {
    runtime_file("PROKOP_START_RETRY_PID_FILE", "start-retry.pid")
}
pub(super) fn failure() -> String {
    runtime_file("PROKOP_START_FAILURE_FILE", "start.failure")
}
pub(super) fn marker(path: &str, reason: &str, extra: &str) -> bool {
    let data = format!("reason={reason}\nupdated_at={}\n{extra}", now().as_secs());
    replace(Path::new(path), data.as_bytes(), 0o600).is_ok()
}
pub(super) fn mark(path: &str, reason: &str, attempt: &str) -> bool {
    let extra = decimal(attempt).map_or_else(String::new, |_| format!("attempts={attempt}\n"));
    marker(path, reason, &extra)
}
pub(super) fn attempts(path: &str) -> u64 {
    let body = read(path);
    if !matches!(
        state::value(&body, "reason"),
        Some("start_failed" | "wan_retry_failed")
    ) {
        return 0;
    }
    state::value(&body, "attempts")
        .and_then(decimal)
        .unwrap_or(1)
}
pub(super) fn delay(attempt: u64) -> u64 {
    let start = number_env("PROKOP_START_RETRY_DELAY_SECONDS", 30).max(1);
    let limit = number_env("PROKOP_START_RETRY_MAX_DELAY_SECONDS", 1800);
    let factor = 1u64
        .checked_shl(attempt.saturating_sub(1).min(64) as u32)
        .unwrap_or(u64::MAX);
    start.saturating_mul(factor).min(limit)
}
pub(super) fn deferred() -> Option<String> {
    let body = read(retry());
    (state::value(&body, "reason") == Some("start_deferred")).then(|| {
        state::value(&body, "stop_request")
            .unwrap_or_default()
            .to_owned()
    })
}
pub(super) fn stopped() -> bool {
    stop_requested() && deferred().as_deref() != Some(&stop_value())
}
pub(super) fn user_stop() -> bool {
    fs::read_to_string(stop_file())
        .is_ok_and(|s| state::value(&s, "by").is_none_or(|source| source == "user"))
}
pub(super) fn mark_stop() {
    let mut source = env_or("PROKOP_STOP_SOURCE", "user");
    if !matches!(source.as_str(), "package" | "component") || user_stop() && stopped() {
        source = "user".into();
    }
    let body = format!("{}\nby={source}\n", stamp());
    let _ = replace(Path::new(&stop_file()), body.as_bytes(), 0o600);
    if source == "user" {
        remove_file(explicit());
    }
}

const SHELL: &str = "/bin/sh";
// Fixed shell text, no options or filenames interpolated. An obsolete
// timer must not remove its replacement's PID file and trigger its start.
const TIMER: &str = r#"unset PROKOP_START_REQUEST PROKOP_UI_ACTION_TRACKED
sleep "$3" & child=$!
trap 'kill "$child" 2>/dev/null; exit 0' TERM INT
wait "$child" || exit 1
read -r pid <"$1" || exit 0
[ "$pid" = "$$" ] || exit 0
rm -f "$1"
exec "$2" retry_start_on_wan_up"#;
fn scheduled(path: &str) -> Option<process::Identity> {
    let id = process::Identity::load(path)?;
    let exe = fs::canonicalize(SHELL).ok()?;
    let exe = exe.to_string_lossy();
    let init = service_init();
    if id.matches(&exe, &[SHELL, "-c", TIMER, "sh", path, &init], false, false) {
        return Some(id);
    }
    // Recognise timers started before an upgrade.
    let old=format!("unset PROKOP_START_REQUEST PROKOP_UI_ACTION_TRACKED; sleep \"$1\"; 'rm' '-f' {}; exec {} 'retry_start_on_wan_up'",quoted(path),quoted(&init));
    id.matches(&exe, &[SHELL, "-c", &old], false, false)
        .then_some(id)
}
pub(super) fn cancel(path: &str) {
    if let Some(timer) = scheduled(path) {
        if process::ticks(&timer.pid).is_some_and(|v| timer.ticks.is_empty() || v == timer.ticks) {
            process::signal_pid(&timer.pid, "-TERM");
        }
    }
    remove_file(path);
}
pub(super) fn schedule(path: &str, seconds: &str) -> bool {
    if scheduled(path).is_some() {
        return true;
    }
    remove_file(path);
    if ensure_parent(Path::new(path)).is_err() {
        return false;
    }
    let delay = decimal(seconds).unwrap_or(30).to_string();
    let Ok(mut child) =
        detached(SHELL, &["-c", TIMER, "sh", path, &service_init(), &delay]).spawn()
    else {
        return false;
    };
    if process::Identity::record(path, child.id()).is_ok() {
        return true;
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}
pub(super) fn drop_retry(status: u8) {
    remove_file(retry());
    cancel(&pidfile());
    resolve(status);
}
pub(super) fn action(
    running: bool,
    enabled: bool,
    pending: bool,
    monitor: bool,
    stop: bool,
) -> &'static str {
    if running {
        if monitor {
            "reload"
        } else {
            "skip_running"
        }
    } else if stop {
        "skip_stopped"
    } else if !enabled {
        "skip_disabled"
    } else if !pending {
        "skip_no_retry"
    } else {
        "start"
    }
}
pub(super) fn wan(init: &Init<'_>, handle: bool) -> Result<u8> {
    let monitor = if handle {
        let s = init.router.settings()?;
        s.s("enable_badwan_interface_monitoring") == "1"
            && s.s("badwan_monitored_interfaces")
                .split_ascii_whitespace()
                .any(|s| s == "wan")
    } else {
        false
    };
    let deferred = deferred().is_some();
    let file = retry();
    let pending = exists(&file);
    let action = action(
        init.running(),
        deferred || enabled(),
        pending,
        monitor,
        stopped(),
    );
    match action {
        "reload" => {
            drop_retry(0);
            log("info", "Reloading Prokop after monitored WAN came up");
            Ok(execute(&mut command(
                &service_init(),
                &["reload", "badwan_interface_up"],
            )))
        }
        "skip_running" | "skip_disabled" | "skip_stopped" => {
            let code = u8::from(action != "skip_running");
            if handle && action != "skip_disabled" {
                drop_retry(code);
            } else {
                if action == "skip_stopped" && pending {
                    log(
                        "info",
                        "Automatic Prokop start retry skipped: Prokop was stopped",
                    );
                }
                remove_file(file);
                resolve(code);
            }
            Ok(0)
        }
        "start" => {
            if handle && attempts(&file) > 0 {
                cancel(&pidfile());
                mark(
                    &file,
                    state::value(&read(&file), "reason").unwrap_or("start_failed"),
                    "0",
                );
            }
            if !deferred {
                log("info", "Retrying failed Prokop start after WAN came up");
            }
            let status = execute(&mut command(
                &service_init(),
                &["start", if deferred { "deferred" } else { "triggered" }],
            ));
            if status != 0 {
                if deferred {
                    log(
                        "error",
                        &format!("Deferred Prokop start request failed with status {status}"),
                    );
                    resolve(status);
                } else {
                    log(
                        "error",
                        &format!("Prokop automatic recovery request failed with status {status}"),
                    );
                }
            }
            Ok(status)
        }
        _ => Ok(0),
    }
}

fn valid_request(key: &str) -> String {
    let s = env_or(key, "");
    if s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        s
    } else {
        String::new()
    }
}
pub(super) fn after_stop() -> String {
    valid_request("PROKOP_START_AFTER_STOP")
}
pub(super) fn result_path(id: &str) -> PathBuf {
    state_dir().join(format!("start-result.{id}"))
}
pub(super) fn result_files() -> impl Iterator<Item = PathBuf> {
    children_with_prefix(&state_dir().join("start-result"), ".")
}
fn result(path: &Path, status: &str) {
    let _ = replace(path, format!("status={status}\n").as_bytes(), 0o600);
}
fn resolve(status: u8) {
    for path in result_files() {
        if path.extension().is_none_or(|s| s != "tmp") && read(&path).trim() == "status=deferred" {
            result(&path, &status.to_string());
        }
    }
}
fn report(status: &str) {
    let id = valid_request("PROKOP_START_REQUEST");
    if !id.is_empty() {
        result(&result_path(&id), status);
    }
}
pub(super) fn finished(reason: &str, status: u8, stop: bool) {
    if reason == "triggered" {
        if status == 0 {
            log(
                "info",
                "Prokop recovered automatically after a failed start",
            );
        } else if !stop {
            log(
                "error",
                "Prokop automatic recovery attempt failed; see the preceding startup logs",
            );
        }
    }
    resolve(status);
    report(&status.to_string());
}
pub(super) fn defer(reason: &str, stop: &str, wait: u64) -> u8 {
    report("deferred");
    if !marker(
        &retry(),
        "start_deferred",
        &format!("stop_request={stop}\n"),
    ) || !schedule(
        &pidfile(),
        &env_or("PROKOP_START_DEFERRED_RETRY_DELAY_SECONDS", "5"),
    ) {
        log(
            "error",
            "Prokop start could not get the runtime lock, and its retry could not be scheduled",
        );
        finished(reason, 1, false);
    } else if reason != "deferred" {
        log("warn",&format!("Prokop start deferred: another operation held the runtime lock for {wait} s; the start runs once the lock is released"));
    }
    1
}
pub(super) fn failed_start(reason: &str, status: u8) {
    if stop_requested() {
        drop_retry(status);
        log(
            "info",
            "Prokop start did not complete because a stop was requested; no automatic retry",
        );
    } else if exists(failure()) {
        drop_retry(status);
        let why = read(failure());
        if why.contains("reason=runtime_guard_active") {
            log("error","Prokop startup retry suppressed: a failed transition kept its fail-closed guard (runtime_guard_active); restart Prokop to recover");
        } else if why.contains("reason=legacy_runtime_active") {
            log("error",&format!("Prokop startup retry suppressed: Forkop is still active; run the Prokop installer to migrate: {}",installer()));
        } else {
            log("error","Prokop startup retry suppressed because all rule-set download sources failed; see the fatal startup error in LuCI logs");
        }
    } else {
        let file = retry();
        let n = attempts(&file).saturating_add(1);
        let wait = delay(n);
        if mark(
            &file,
            if reason == "triggered" {
                "wan_retry_failed"
            } else {
                "start_failed"
            },
            &n.to_string(),
        ) && schedule(&pidfile(), &wait.to_string())
        {
            log("warn",&format!("Prokop start failed; scheduled an automatic retry in {wait} s (failed starts in a row: {n})"));
        } else {
            log(
                "error",
                "Prokop start failed and automatic retry could not be scheduled",
            );
        }
    }
}
