use super::*;
fn offloading(router: &Router) -> Result<Value> {
    let mut cursor = router.cursor()?;
    if !cursor.load("firewall") {
        return Ok(
            json!({"state":"unavailable","provenance":"configured","reason":"firewall_config_unreadable"}),
        );
    }
    let data = cursor.sections("firewall", "defaults");
    let flag = |key: &str| {
        let v = data[0].s(key);
        yes(v.trim()) || v.trim().eq_ignore_ascii_case("enabled")
    };
    let software = flag("flow_offloading");
    Ok(
        json!({"state":if software{"warning"}else{"ok"},"provenance":"configured","software":software,"hardware":software&&flag("flow_offloading_hw")}),
    )
}
fn ipv6() -> Value {
    let handled = ipv6_available();
    let Ok(data) = fs::read_to_string(env_or("PROKOP_IF_INET6_FILE", "/proc/net/if_inet6")) else {
        return json!({"state":if handled{"unavailable"}else{"ok"},"provenance":"observed","prokop_ipv6":handled,"global_interfaces":[],
            "reason":handled.then_some("address_list_unreadable")});
    };
    let names = data
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let address = fields.next()?;
            let name = fields.nth(4)?;
            (address.len() == 32
                && address.starts_with(['2', '3'])
                && address.bytes().all(|c| c.is_ascii_hexdigit())
                && name != "lo")
                .then_some(name)
        })
        .collect::<std::collections::BTreeSet<_>>();
    json!({"state":if !names.is_empty()&&!handled{"warning"}else{"ok"},"provenance":"observed","prokop_ipv6":handled,"global_interfaces":names})
}
fn clock_row(router: &Router) -> Value {
    #[cfg(not(feature = "legacy-tests"))]
    let status = {
        let _ = router;
        clock::status()
    };
    #[cfg(feature = "legacy-tests")]
    let unavailable =
        |reason: &str| json!({"state":"unavailable","provenance":"observed","reason":reason});
    // Honor an optional external clock provider passed with -L.
    #[cfg(feature = "legacy-tests")]
    let status = if !router.standalone()
        && (router
            .libraries
            .iter()
            .any(|dir| dir.join("core/clock.uc").is_file())
            || !router.lib.join("core/clock.uc").is_file())
    {
        let mut cmd = router.binding();
        cmd.arg("-L").arg(&router.lib).args(["-e",r#"let c;try {c=require("core.clock");} catch(e) {exit(0);} print(sprintf("%J",c.status()));"#]);
        match capture(&mut cmd) {
            None => return unavailable("clock_status_failed"),
            Some(s) if s.is_empty() => return unavailable("clock_module_missing"),
            Some(s) => parsed(&s),
        }
    } else {
        clock::status()
    };
    let state = match status.s("state").as_str() {
        "synced" => "ok",
        "unsynced" => "warning",
        _ => "not_checked",
    };
    let mut row =
        json!({"state":state,"provenance":"observed","clock_state":status.opt("state","unknown")});
    for key in ["source", "stratum", "observed_at", "reason"] {
        if !status[key].is_null() {
            row[key] = status[key].clone()
        }
    }
    row
}
fn limits(raw: &str) -> Option<(i64, i64)> {
    let parse = |value: &str| {
        if value == "unlimited" {
            Some(-1)
        } else {
            value.parse::<i64>().ok()
        }
    };
    raw.lines().find_map(|line| {
        let mut fields = line.strip_prefix("Max open files")?.split_whitespace();
        Some((parse(fields.next()?)?, parse(fields.next()?)?))
    })
}
fn files() -> Value {
    let pid = env::var("PROKOP_ENV_SING_BOX_PID").unwrap_or_else(|_| {
        state::sing_box_pid(&parsed(&output(
            "ubus",
            &["call", "service", "list", r#"{"name":"sing-box"}"#],
        )))
    });
    if !process::valid_pid(&pid) {
        return json!({"state":"not_checked","provenance":"observed","reason":"sing_box_not_running"});
    }
    let proc = Path::new(&env_or("PROKOP_PROC_DIR", "/proc")).join(pid);
    let (Some((soft, hard)), Ok(entries)) = (
        limits(&read(proc.join("limits"))),
        fs::read_dir(proc.join("fd")),
    ) else {
        return json!({"state":"unavailable","provenance":"observed","reason":"process_unreadable"});
    };
    let open = entries.count();
    let warning = soft > 0 && (open as i128) * 100 >= i128::from(soft) * 80;
    json!({"state":if warning{"warning"}else{"ok"},"provenance":"observed","open":open,"soft_limit":soft,"hard_limit":hard})
}
pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    if arg(args, 0) != "check" {
        return Ok(1);
    }
    let v = json!({"flow_offloading":offloading(router).unwrap_or_else(|_|json!({"state":"unavailable","reason":"check_failed"})),
        "ipv6":ipv6(),"clock":clock_row(router),"sing_box_files":files(),"ip_command":ip_command::resolve().row()});
    println!("{}", json_text(&v));
    Ok(0)
}
