//! Poll the inexpensive fw4 state stamp. Only query nft after fw4 changes
//! or on a periodic sweep, and never wake an explicitly stopped service.
use super::*;
use std::{os::unix::fs::MetadataExt, time::Duration};

fn stamp(path: &str) -> Option<(i64, i64, u64, u64)> {
    fs::metadata(path)
        .ok()
        .map(|m| (m.mtime(), m.mtime_nsec(), m.ino(), m.len()))
}
/// Prokop runs and nothing is restarting it.
pub(super) fn settled() -> bool {
    let lock = env_or("PROKOP_RELOAD_LOCK_DIR", "/var/run/prokop.reload.lock");
    read(state_dir().join("shutdown_correctly")) == "0\n" && !stop_requested() && !lock::busy(lock)
}
fn check(init: &str, trigger: &str) -> &'static str {
    if !settled() {
        return "idle";
    }
    let table = env_or("PROKOP_NFT_TABLE", "ProkopTable");
    if nft::table_present(&table) {
        return "present";
    }
    log(
        "warn",
        &format!("Firewall: {table} is gone ({trigger}); reloading Prokop"),
    );
    if quiet(init, &["reload", "firewall"]) {
        return "reloaded";
    }
    log(
        "error",
        &format!("Firewall: the reload after {table} was gone failed"),
    );
    "failed"
}
fn child(router: &Router, module: &str, action: &str) -> Option<std::process::Child> {
    router
        .module(module, &[action])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}
fn ended(child: &mut Option<std::process::Child>) -> bool {
    child
        .as_mut()
        .is_none_or(|c| !matches!(c.try_wait(), Ok(None)))
}
fn setting(key: &str, default: u64) -> u64 {
    decimal(&env_or(&format!("PROKOP_FW_WATCH_{key}"), "")).unwrap_or(default)
}
pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let init = env_or("PROKOP_SERVICE_INIT", "/etc/init.d/prokop");
    match arg(args, 0) {
        "watch" => {}
        "check" => {
            println!("{}", check(&init, "manual check"));
            return Ok(0);
        }
        _ => return Err(invalid("usage: fw_watch watch|check")),
    }
    let file = env_or("PROKOP_FW4_STATE_FILE", "/var/run/fw4.state");
    let traffic = state_dir().join("traffic.json");
    let delay = Duration::from_millis(setting("INTERVAL_MS", 2000));
    let sweep = setting("SWEEP_PASSES", 30);
    let wait = setting("BACKOFF_PASSES", 15);
    let expiry = setting("TRAFFIC_PASSES", 1800).max(1);
    let limit = setting("ITERATIONS", 0);
    let mut last = stamp(&file);
    let mut orphaned = 0;
    let mut next = 0;
    let mut checked = 0;
    let mut repair: Option<std::process::Child> = None;
    let mut delivery: Option<std::process::Child> = None;
    // When launched through the compatibility entry point, exit with it.
    let pid = std::process::id().to_string();
    let parent = process::stat_field(&pid, 1);
    for index in 1..=if limit == 0 { u64::MAX } else { limit } {
        std::thread::sleep(delay);
        if process::stat_field(&pid, 1) != parent {
            break;
        }
        if !exists(&init) {
            orphaned += 1;
            if orphaned >= 5 {
                quiet(
                    "ubus",
                    &[
                        "call",
                        "service",
                        "delete",
                        &json_text(&json!({"name":"prokop-fw-watch"})),
                    ],
                );
                break;
            }
            continue;
        }
        orphaned = 0;
        if index % 15 == 0 {
            let config = read(config_file());
            if config.contains("scenario_active") {
                config::scenarios::expire(router);
            }
            if priority::temporary::pending() && settled() {
                priority::temporary::expire(router);
            }
            if ended(&mut repair) && config.contains("self_heal_") && diagnostics::heal::due(router)
            {
                repair = child(router, "diagnostics/health", "auto");
            }
            // It ends by itself with this process, with Prokop or when no
            // rule asks for it.
            if ended(&mut delivery) && config.contains("delivery_watch '1'") && settled() {
                delivery = child(router, "diagnostics/delivery", "watch");
            }
        }
        if index % expiry == 0 && exists(&traffic) {
            router.check("diagnostics/traffic", &["expire"]);
        }
        let current = stamp(&file);
        let changed = current != last;
        last = current;
        if index < next || (!changed && index - checked < sweep) {
            continue;
        }
        checked = index;
        let result = check(
            &init,
            if changed {
                "firewall restarted"
            } else {
                "periodic check"
            },
        );
        if matches!(result, "reloaded" | "failed") {
            next = index.saturating_add(wait).saturating_add(1);
        }
    }
    Ok(0)
}
