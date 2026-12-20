use super::*;

const ORDER: [&str; 6] = [
    "prokop",
    "sing_box",
    "zapret",
    "zapret2",
    "byedpi",
    "torrserver",
];
pub(in crate::router) fn normalize(name: &str) -> &str {
    match name {
        "sing-box" | "singbox" => "sing_box",
        v => v,
    }
}
fn known(name: &str) -> bool {
    ORDER.contains(&name)
        || matches!(
            name,
            "zapret_manager" | "packet_steering" | "direct_proxy" | "torrserver_direct"
        )
}
fn directory() -> PathBuf {
    runtime_file(
        "PROKOP_COMPONENT_UPDATE_CHECK_CACHE_DIR",
        "component-update-checks",
    )
    .into()
}
fn time_file() -> String {
    runtime_file(
        "PROKOP_COMPONENT_UPDATE_CHECK_STATE_FILE",
        "component-update-check.timestamp",
    )
}
fn path(name: &str) -> PathBuf {
    directory().join(format!("{name}.json"))
}
fn interval(router: &Router) -> String {
    state::signature::update(&router.settings().unwrap_or_default(), true)
}
fn cacheable(v: &Value) -> bool {
    v["success"] == true
        && v["action"] == "check_update"
        && known(normalize(&v.s("component")))
        && matches!(v.s("status").as_str(), "latest" | "outdated" | "dev")
}
fn save(data: &Value, notify: bool) -> bool {
    if !cacheable(data) {
        return false;
    }
    let raw = data.s("component");
    let name = normalize(&raw);
    let file = path(name);
    let previous = read_json(&file);
    let value = json!({"success":true,"component":name,"action":"check_update","message":data.s("message"),
        "current_version":data.s("current_version"),"latest_version":data.s("latest_version"),
        "release_url":data.s("release_url"),"changed":0,"status":data.s("status"),"updated_at":seconds()});
    if private_json(file, &value).is_err() {
        return false;
    }
    if notify
        && value["status"] == "outdated"
        && (previous["status"] != "outdated"
            || previous["latest_version"] != value["latest_version"])
    {
        log(
            "info",
            &format!("[component-update] {name} {}", value.s("latest_version")),
        );
    }
    true
}
pub(super) fn after(router: &Router, data: &Value) {
    let raw = data.s("component");
    let name = normalize(&raw);
    if !known(name) {
        return;
    }
    if data["action"] == "remove" && data["success"] == true {
        remove_file(path(name));
        return;
    }
    if interval(router).is_empty() {
        return;
    }
    let action = data.s("action");
    if action == "check_update" {
        save(data, false);
    } else if data["success"] == true && (action == "install" || action.starts_with("install_")) {
        let mut result = data.clone();
        result["action"] = "check_update".into();
        result["status"] = "latest".into();
        result["message"] = "Latest version is installed".into();
        if data.s("latest_version").is_empty() {
            result["latest_version"] = data.s("current_version").into();
        }
        save(&result, false);
    }
}
pub(super) fn clear() {
    for file in fs::read_dir(directory()).into_iter().flatten().flatten() {
        if file.path().extension().is_some_and(|ext| ext == "json") {
            remove_file(file.path());
        }
    }
    remove_file(time_file());
}
pub(super) fn print(router: &Router) {
    let enabled = !interval(router).is_empty();
    let mut results = Vec::new();
    if enabled {
        results.extend(ORDER.iter().map(|n| read_json(path(n))).filter(cacheable));
    }
    show(&json!({"enabled":enabled,"results":results}));
}
pub(super) fn command_for(
    router: &Router,
    name: &str,
    action: &str,
    version: Option<&str>,
) -> Command {
    let mut cmd = module(
        router,
        "components/action",
        &["component-action", name, action],
    );
    cmd.args(version)
        .env("PROKOP_UI_COMPONENT_ACTION_TRACKED", "1")
        .env("UPDATES_JOB_DIR", jobs::component_dir())
        .env("PROKOP_CONFIG_NAME", uci::package())
        .env("PROKOP_BIN", bin())
        .env("PROKOP_LIB", router.modules())
        .env("PROKOP_SERVICE_INIT", service_init());
    cmd
}
fn installed(router: &Router, name: &str) -> bool {
    match name {
        "prokop" => true,
        "sing_box" => exists("/usr/bin/sing-box"),
        "torrserver" => silent(&mut module(
            router,
            "torrserver/manager",
            &["managed-quick"],
        )),
        _ => silent(&mut module(
            router,
            &format!("providers/{name}/runtime"),
            &["installed"],
        )),
    }
}
pub(super) fn scheduled(router: &Router) -> Result<u8> {
    let value = interval(router);
    if value.is_empty() {
        return Ok(0);
    }
    let Some(secs) = cron::automatic(&value) else {
        log(
            "error",
            &format!("Invalid component_update_check_interval value: {value}"),
        );
        return Ok(1);
    };
    let due = || {
        due_at(
            Some(now().as_secs()),
            decimal(&head(time_file())),
            Some(secs),
        ) == Some(true)
    };
    if !due() {
        return Ok(0);
    }
    let dir = runtime_file(
        "PROKOP_COMPONENT_UPDATE_CHECK_LOCK_DIR",
        "component-update-check.lock",
    );
    let Some(_lock) = Held::acquire(router, &dir, None) else {
        return Ok(0);
    };
    if !due() {
        return Ok(0);
    }
    fs::create_dir_all(directory())?;
    for name in ORDER.iter().filter(|s| installed(router, s)) {
        if let Ok((0, output)) = combined(&mut command_for(router, name, "check_update", None)) {
            if let Some(v) = output_object(&output) {
                save(&v, true);
            }
        }
    }
    if replace(
        Path::new(&time_file()),
        format!("{}\n", seconds()).as_bytes(),
        0o600,
    )
    .is_err()
    {
        log("error", "Failed to write component update check timestamp");
        return Ok(1);
    }
    Ok(0)
}
