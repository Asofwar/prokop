use super::*;
use config::urltest::{tolerance, valid_url};

fn identifier(id: &str, name: &str, kind: &str) -> Check {
    if !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Ok(());
    }
    Err(format!("Invalid {kind} identifier '{id}' in rule '{name}'. Use latin letters, digits and underscores. Aborted."))
}
fn mode(s: &Value, name: &str, group: Option<&str>) -> Check {
    let mode = s.s("filter_mode");
    if !matches!(mode.as_str(), "include" | "exclude" | "disabled" | "mixed") {
        if let Some(group) = group {
            let level = s.s("id");
            return Err(format!("Invalid Priority filter mode '{mode}' in rule '{name}', priority '{group}', level '{level}'. Aborted."));
        }
        if mode.is_empty() {
            return Ok(());
        }
        return Err(format!(
            "Invalid URLTest filter mode '{mode}' in rule '{name}'. Aborted."
        ));
    }
    let detect = s.s("detect_server_country");
    if mode != "disabled" && !matches!(detect.as_str(), "" | "flag_emoji" | "country_is") {
        return Err(format!(
            "Invalid server country detection mode '{detect}' in rule '{name}'. Aborted."
        ));
    }
    Ok(())
}
fn filters(s: &Value, name: &str, priority: bool) -> Check {
    let mode = s.s("filter_mode");
    for side in ["include", "exclude"] {
        if mode != "mixed" && mode != side {
            continue;
        }
        let fields = if side == "include" && !priority {
            ["regex", "countries"]
        } else {
            ["countries", "regex"]
        };
        for field in fields {
            for v in s.list(&format!("{side}_{field}")) {
                if v.is_empty() {
                    continue;
                }
                if field == "regex" && !references::regex(&v) {
                    return Err(format!(
                        "Invalid URLTest regular expression '{v}' in rule '{name}'. Aborted."
                    ));
                }
                if field == "countries" && !references::country(&v) {
                    return Err(format!(
                        "Invalid country code '{v}' in rule '{name}'. Aborted."
                    ));
                }
            }
        }
        if !s.on(&format!("{side}_proxy_parameters")) {
            continue;
        }
        for (key, label, allowed) in [
            (
                "protocols",
                "protocol",
                "anytls direct http hysteria2 shadowsocks socks trojan tuic vless vmess",
            ),
            (
                "transports",
                "transport",
                "tcp ws grpc http httpupgrade xhttp",
            ),
            ("securities", "security", "none tls reality"),
        ] {
            for v in s.list(&format!("{side}_{key}")) {
                let v = v.to_ascii_lowercase();
                if !v.is_empty() && !allowed.split_ascii_whitespace().any(|w| w == v) {
                    return Err(format!(
                        "Invalid proxy {label} '{v}' in rule '{name}'. Aborted."
                    ));
                }
            }
        }
    }
    Ok(())
}
fn idle(s: &Value, label: &str) -> Check {
    let raw = s.s("idle_timeout");
    let interval = s.s("check_interval");
    if check_seconds(&interval)
        .zip(check_seconds(&raw))
        .is_some_and(|(check, timeout)| check > timeout)
    {
        return Err(format!("The idle_timeout {raw} of {label} is shorter than its check interval {interval}, which sing-box refuses. Make idle_timeout at least the check interval or clear it. Aborted."));
    }
    Ok(())
}
fn urltest(s: &Value, name: &str) -> Check {
    let id = s.s("id");
    identifier(&id, name, "URLTest")?;
    mode(s, name, None)?;
    let label = format!("rule.{name}.urltest.{id}");
    required(
        &s.s("check_interval"),
        &format!("{label}.urltest_check_interval"),
    )?;
    let v = s.s("tolerance");
    let v = v.trim();
    if !matches!(decimal(v), Some(0..=10000)) {
        return Err(format!("Invalid URLTest tolerance '{v}' in rule '{name}', URLTest '{id}'. Use a number from 0 to 10000. Aborted."));
    }
    url(&s.s("testing_url"), &format!("{label}.testing_url"))?;
    if !s.s("idle_timeout").is_empty() {
        required(&s.s("idle_timeout"), &format!("{label}.idle_timeout"))?;
        idle(s, &label)?;
    }
    filters(s, name, false)
}
fn priority(s: &Value, name: &str, protected: bool) -> Check {
    let group = s.s("id");
    identifier(&group, name, "priority")?;
    if s.s("display_name").trim().is_empty() {
        return Err(format!(
            "Priority group '{group}' in rule '{name}' has no display name. Aborted."
        ));
    }
    let label = format!("rule.{name}.priority.{group}");
    if recovery::threshold(s, "recovery_success_threshold").is_none() {
        return Err(format!(
            "{label}.recovery_success_threshold must be an integer from 1 to 10. Aborted."
        ));
    }
    url(&s.s("health_url"), &format!("{label}.health_url"))?;
    for key in [
        "active_check_interval",
        "check_timeout",
        "recovery_check_interval",
        "fastest_check_interval",
    ] {
        if key != "fastest_check_interval" || s.on("switch_to_faster_same_priority") {
            required(&s.s(key), &format!("{label}.{key}"))?;
        }
    }
    for level in s.items("levels") {
        let id = level.s("id");
        identifier(&id, name, "priority")?;
        if level.s("display_name").trim().is_empty() {
            return Err(format!("Priority level '{id}' in rule '{name}', priority '{group}' has no display name. Aborted."));
        }
        let order = level.s("order");
        let order = order.trim();
        if !digits(order) {
            return Err(format!("Invalid priority level order '{order}' in rule '{name}', priority '{group}', level '{id}'. Use a non-negative integer. Aborted."));
        }
        if level.on("direct") {
            if protected {
                return Err(format!("Rule '{name}' enables the VPN kill-switch, but priority '{group}' level '{id}' sends traffic directly. Remove the direct level or disable the kill-switch. Aborted."));
            }
            continue;
        }
        self::level(level, name, &group)?;
    }
    Ok(())
}
pub(in crate::router) fn level(level: &Value, name: &str, group: &str) -> Check {
    mode(level, name, Some(group))?;
    filters(level, name, true)
}
pub(super) fn check(section: &Value, name: &str) -> Check {
    let data = &section["__inputs"];
    for item in data.items("urltests") {
        urltest(item, name)?;
    }
    for group in data.items("groups") {
        priority(group, name, section.on("kill_switch"))?;
    }
    Ok(())
}
pub(super) fn overrides(data: &Value) -> Check {
    for o in data.items("overrides") {
        let name = o.s("rule");
        let tag = o.s("tag");
        if tag.is_empty()
            || !data.items("sections").iter().any(|s| {
                s.s(".name") == name && s.flag("enabled", true) && connection(&s.s("action"))
            })
        {
            continue;
        }
        let label = format!("URLTest override '{tag}' of rule '{name}'");
        for key in ["check_interval", "idle_timeout"] {
            required(&o.s(key), &format!("{label} ({key})"))?;
        }
        idle(o, &label)?;
        let raw = o.s("tolerance");
        let Some(n @ 0..=65535) = tolerance(&raw) else {
            return Err(format!(
                "Invalid tolerance '{raw}' for {label}. Use a number from 0 to 65535. Aborted."
            ));
        };
        if !digits(raw.trim()) {
            log("warn",&format!("Tolerance '{raw}' for {label} is not a plain number; sing-box uses {n}. Save the URLTest settings on the dashboard again"))
        }
        let value = o.s("testing_url");
        if !valid_url(value.trim()) {
            log("warn",&format!("URL value for {label} (testing_url) is not an http:// or https:// URL with a host: {value}. sing-box starts with it, but may be unable to test the servers of the group. Set the testing URL on the dashboard"))
        }
        let interrupt = o.s("interrupt_exist_connections");
        if !matches!(interrupt.as_str(), "" | "0" | "1") {
            log("warn",&format!("Invalid interrupt_exist_connections '{interrupt}' for {label}; existing connections are not interrupted. Use 0 or 1"))
        }
    }
    Ok(())
}
