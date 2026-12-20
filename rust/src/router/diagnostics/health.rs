use super::*;
fn view(i: &Value) -> Value {
    let runtime = i["runtime_guard"] == true;
    let restore = i["restore_guard"] == true;
    let guard = runtime || restore || i["guard"] == true;
    let pending = i["package_pending"] == true;
    let service = &i["ui"]["service"];
    let p = &service["prokop"];
    let sing = &service["sing_box"];
    let transition = matches!(
        p.s("status").as_str(),
        "starting" | "stopping" | "restarting" | "reloading"
    );
    let status = if transition {
        "transitioning"
    } else if p["running"].is_null() {
        "unknown"
    } else if p.on("running") {
        "ok"
    } else if p.on("stopped_by_user") {
        "stopped"
    } else if p.on("not_started") {
        "not_started"
    } else {
        "error"
    };
    let events = i.items("events");
    let last = events
        .iter()
        .rev()
        .find(|e| {
            !matches!(
                e.s("kind").as_str(),
                "cron_refresh" | "config_migration" | "snapshot_clear" | "history_clear"
            )
        })
        .unwrap_or(&Value::Null);
    let reload = events.iter().rev().find(|e| {
        matches!(
            e.s("kind").as_str(),
            "reload" | "restore" | "autotune_apply" | "autotune_rollback"
        )
    });
    let failed = last["status"] == "failure";
    let action = if !guard {
        None
    } else if transition || i["transaction"] == true {
        Some("wait")
    } else if runtime {
        Some("restart")
    } else {
        restore.then_some("restore")
    };
    let overall = if guard || pending || failed {
        "error"
    } else if status == "ok" && last["status"] == "recovered" {
        "recovered"
    } else {
        status
    };
    let user = p.on("dhcp_user_managed");
    let configured = p.on("dns_configured");
    let drift = !user && configured && p.s("dns_complete") == "0";
    let warning = drift || !user && p.s("dns_configured") == "0";
    let b = &i["bridge_netfilter"];
    let loaded = b["loaded"] == true;
    json!({"overall":overall,"service":{"prokop":status,"sing_box":if sing["running"].is_null(){"unknown"}else if sing.on("running"){"ok"}else{"error"}},
        "dns":{"status":if warning{"warning"}else{"unknown"},"configured":configured,"user_managed":user,"drift":drift},
        "dpi":{"status":if guard{"transitioning"}else{"unknown"}},"lists":{"status":"unknown"},
        "guard":{"active":guard,"runtime":runtime,"restore":restore},"recovery":{"pending":guard||failed,"last_event":last,"action":action},
        "package_recovery":{"pending":pending},"last_reload":reload,"reload":{"busy":i["reload_busy"]==true},
        "bridge_netfilter":{"status":if !b.is_object(){"unknown"}else if loaded{"warning"}else{"ok"},"loaded":loaded,"disabled_by_prokop":b["disabled_by_prokop"]==true},
        "recent_activity":events})
}
fn ui(router: &Router) -> Value {
    let cache =
        Path::new(&env_or("PROKOP_UI_STATE_DIR", "/var/run/prokop/ui-state")).join("current.json");
    if let Ok(time) = fs::metadata(&cache).and_then(|m| m.modified()) {
        if time.elapsed().is_ok_and(|age| age.as_secs() <= 3) {
            let state = read_json(&cache);
            if state.is_object() {
                return state;
            }
        }
    }
    capture(&mut router.subcommand("service/ui", &["get-ui-state"], router.installed()))
        .map_or(Value::Null, |s| parsed(&s))
}
fn current(router: &Router) -> Value {
    let ui = ui(router);
    let table = |name: &str| quiet("nft", &["-t", "list", "table", "inet", name]);
    let runtime = table("ProkopTableDpiGuard")
        || quiet(
            "nft",
            &[
                "list",
                "chain",
                "inet",
                "ProkopTable",
                "prokop_transition_guard",
            ],
        );
    let restore = table("ProkopConfigRestoreDpiGuard");
    let pending = Path::new(&env_or(
        "PROKOP_OPKG_RECOVERY_DIR",
        "/etc/prokop/opkg-package-set-recovery",
    ))
    .join("pending")
    .exists();
    json!({"ui":ui,"runtime_guard":runtime,"restore_guard":restore,"transaction":restore&&snapshots::busy(router),
        "package_pending":pending,"events":history::recent(),"reload_busy":lock::busy(reload_dir())||list_running(router),
        "bridge_netfilter":nft::bridge::status()})
}
pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let input = match arg(args, 0) {
        "record" | "history" | "prune" | "clear" => return history::action(router, args),
        "fixture" => bounded_json(arg(args, 1), 32768),
        "get" => current(router),
        _ => return Ok(1),
    };
    println!("{}", json_text(&view(&input)));
    Ok(0)
}
