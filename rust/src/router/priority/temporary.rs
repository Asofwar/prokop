//! A choice of a node that ends by itself (#36). The deadline counts uptime,
//! which a clock step cannot move, and the record is on flash with its boot
//! id: a reboot ends the choice even when sing-box kept its cache file.
use super::*;

type Reply = std::result::Result<Value, &'static str>;
fn file() -> String {
    env_or(
        "PROKOP_TEMPORARY_NODES_FILE",
        "/etc/prokop/temporary-nodes.json",
    )
}
fn boot() -> String {
    read("/proc/sys/kernel/random/boot_id").trim().into()
}
fn records() -> Value {
    let all = read_json(file());
    if all.is_object() {
        all
    } else {
        json!({})
    }
}
fn save(all: &Value) -> Result<()> {
    if all.as_object().is_none_or(|o| o.is_empty()) {
        remove_file(file());
    } else {
        private_json(file(), all)?;
    }
    Ok(())
}
fn left(record: &Value) -> u64 {
    if record.s("boot") == boot() {
        record["until"]
            .as_u64()
            .unwrap_or_default()
            .saturating_sub(uptime())
    } else {
        0
    }
}
fn try_lock() -> Option<lock::Guard> {
    lock::Guard::try_acquire(state_dir().join("temporary-nodes.lock"))
}
fn wait_lock() -> Option<lock::Guard> {
    (0..10).find_map(|n| {
        if n > 0 {
            sleep_seconds(1)
        }
        try_lock()
    })
}
fn proxies(router: &Router) -> std::result::Result<Value, &'static str> {
    let mut data = clash(router, &["get_proxies"]).ok_or("service_unavailable")?;
    Ok(data["proxies"].take())
}
fn switch(router: &Router, selector: &str, node: &str) -> bool {
    clash(router, &["set_group_proxy", selector, node, "auto"]).is_some()
}
/// Selectors that a worker drives; a choice there would not last.
fn driven(selector: &str) -> bool {
    selector.ends_with("-out-probe")
        || section_caches().any(|cache| cache["priorityGroups"].get(selector).is_some())
}

/// Held while a person switches a selector, so that a deadline does not
/// overrule the choice being made.
pub(in crate::router) fn hold() -> Option<lock::Guard> {
    pending().then(wait_lock).flatten()
}
/// A choice made by hand, the same node included, is not temporary.
pub(in crate::router) fn forget(selector: &str) {
    let mut all = records();
    if all.get(selector).is_some() {
        remove(&mut all, selector);
        let _ = save(&all);
    }
}
pub(in crate::router) fn owns(selector: &str, node: &str) -> bool {
    !node.is_empty() && records()[selector]["node"] == node
}
pub(in crate::router) fn pending() -> bool {
    exists(file())
}
/// For the dashboard: `until` in wall-clock seconds.
pub(in crate::router) fn active() -> Value {
    let mut result = json!({});
    for (selector, record) in records().as_object().into_iter().flatten() {
        result[selector] = json!({"node":record["node"],"previous":record["previous"],
            "until":now().as_secs()+left(record),"problem":record["problem"]});
    }
    result
}

fn set(router: &Router, selector: &str, node: &str, seconds: &str) -> Reply {
    let seconds = decimal(seconds)
        .filter(|n| (60..=86400).contains(n))
        .ok_or("invalid_duration")?;
    let _lock = wait_lock().ok_or("busy")?;
    let proxies = proxies(router)?;
    let proxy = &proxies[selector];
    if driven(selector) || !lifecycle::selectable(proxy, node) {
        return Err("node_unavailable");
    }
    let current = proxy.s("now");
    let mut all = records();
    let old = all.get(selector).cloned().unwrap_or_default();
    let chained = old["node"] == current;
    let previous = if chained {
        old.s("previous")
    } else {
        current.clone()
    };
    if previous == node {
        return if chained {
            give_back(router, &mut all, selector, proxy)
        } else {
            Err("already_selected")
        };
    }
    // What a reboot goes back to. The pin guard's own switch is not a choice.
    if !chained && !pin::moved(selector, &current) {
        lifecycle::remember(selector, &previous);
    }
    // Written first: without a record the choice would stay for good.
    all[selector] = json!({"node":node,"previous":previous,"boot":boot(),"until":uptime()+seconds});
    save(&all).map_err(|_| "storage_error")?;
    if !switch(router, selector, node) {
        if old.is_null() {
            remove(&mut all, selector);
        } else {
            all[selector] = old;
        }
        let _ = save(&all);
        return Err("switch_failed");
    }
    log(
        "info",
        &format!(
            "Selector '{selector}': '{node}' is chosen for {seconds} s, then back to '{previous}'"
        ),
    );
    Ok(json!({"success":true,"until":now().as_secs()+seconds}))
}

/// Ends one choice. A target that is gone is reported, never replaced:
/// the selector keeps what it has, so nothing falls back to direct.
fn give_back(router: &Router, all: &mut Value, selector: &str, proxy: &Value) -> Reply {
    let previous = all[selector].s("previous");
    if proxy.s("now") != previous {
        if !lifecycle::selectable(proxy, &previous) {
            if all[selector]["problem"].is_null() {
                all[selector]["problem"] = "previous_missing".into();
                let _ = save(all);
                log("warn",&format!("Selector '{selector}': the temporary choice is over, but the previous one '{previous}' is gone; the current choice stays until you make another"));
            }
            return Err("previous_missing");
        }
        if !switch(router, selector, &previous) {
            return Err("switch_failed");
        }
    }
    remove(all, selector);
    let _ = save(all);
    log(
        "info",
        &format!("Selector '{selector}': the temporary choice is over, back to '{previous}'"),
    );
    Ok(json!({"success":true}))
}

/// Somebody else moved the selector: a dashboard, or the pin guard after the
/// node failed. A node that a subscription update removed is not that case.
fn replaced(record: &Value, proxy: &Value) -> bool {
    let node = record.s("node");
    proxy.s("now") != node && (proxy.is_null() || lifecycle::selectable(proxy, &node))
}
fn end(router: &Router, selector: &str) -> Reply {
    let _lock = wait_lock().ok_or("busy")?;
    let mut all = records();
    if all.get(selector).is_none() {
        return Err("no_temporary_choice");
    }
    let proxies = proxies(router)?;
    if replaced(&all[selector], &proxies[selector]) {
        forget(selector);
        return Err("no_temporary_choice");
    }
    give_back(router, &mut all, selector, &proxies[selector])
}
/// Called about every 30 seconds while Prokop runs and no reload does.
pub(in crate::router) fn expire(router: &Router) {
    let Some(_lock) = try_lock() else { return };
    let Ok(proxies) = proxies(router) else { return };
    if proxies.as_object().is_none_or(|o| o.is_empty()) {
        return;
    }
    let mut all = records();
    let selectors: Vec<String> = all
        .as_object()
        .into_iter()
        .flat_map(|o| o.keys().cloned())
        .collect();
    for selector in selectors {
        let proxy = &proxies[&selector];
        let record = &all[&selector];
        if replaced(record, proxy) {
            remove(&mut all, &selector);
            let _ = save(&all);
        } else if left(record) == 0 || proxy.s("now") != record.s("node") {
            let _ = give_back(router, &mut all, &selector, proxy);
        }
    }
}

fn message(error: &str) -> &'static str {
    match error {
        "invalid_duration" => "A temporary choice lasts from 60 to 86400 seconds",
        "busy" => "Another change of a temporary choice is in progress",
        "service_unavailable" => "sing-box does not answer",
        "node_unavailable" => "The selector has no such choice",
        "already_selected" => "This is the current choice already",
        "no_temporary_choice" => "The selector has no temporary choice",
        "previous_missing" => "The previous choice is gone; choose another one",
        "storage_error" => "The timer could not be saved, so nothing was changed",
        _ => "sing-box refused to switch",
    }
}
pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let selector = arg(args, 2);
    let reply = match arg(args, 1) {
        "set" => set(router, selector, arg(args, 3), arg(args, 4)),
        "return" => end(router, selector),
        _ => {
            return Err(invalid(
                "usage: temporary_node set <selector> <node> <seconds> | return <selector>",
            ))
        }
    }
    .unwrap_or_else(|error| json!({"success":false,"error":error,"message":message(error)}));
    println!("{}", json_text(&reply));
    Ok(u8::from(reply["success"] != true))
}
