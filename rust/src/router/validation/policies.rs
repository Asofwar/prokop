//! Invariants used both before a reload and before producing any candidate
//! sing-box configuration, including list bootstrap and offline previews.
use super::*;
use std::collections::HashMap;
fn native(settings: &Value, rules: &[Value]) -> Check {
    let mut ports = HashMap::new();
    let mut tables = HashMap::new();
    for s in rules.iter().filter(|s| s.flag("enabled", true)) {
        let mode = s.opt("dns_mode", "fakeip");
        if mode == "fakeip" {
            continue;
        }
        let name = s.s(".name");
        let error = |reason: &str| format!("Native DNS ({name}): {reason}");
        if mode != "native" || !connection(&s.s("action")) {
            return Err(error("choose FakeIP or use a Connection rule."));
        }
        if settings.on("dont_touch_dhcp") {
            return Err(error("requires Prokop-managed dnsmasq."));
        }
        if !s["__inputs"].items("privacy").is_empty() {
            return Err(error("the privacy profile requires FakeIP."));
        }
        if !s.s("ports").is_empty() || !s.s("ports_text").is_empty() {
            return Err(error("port filters require FakeIP."));
        }
        let via = &s["__inputs"]["tunnel"];
        if via.is_object() {
            let dev = via.s("dev");
            if tables
                .insert(via.s("table"), dev.clone())
                .is_some_and(|d| d != dev)
            {
                return Err(error("interface routing table collision."));
            }
        }
        if let Some(other) = ports.insert(native_port(&name), name.clone()) {
            return Err(error(&format!(
                "same local port as {other}. Rename one rule."
            )));
        }
    }
    Ok(())
}
fn overrides(raw: &str, name: &str) -> bool {
    let zone = raw.strip_prefix('*').unwrap_or(raw);
    let zone = zone.strip_prefix('.').unwrap_or(zone).trim_end_matches('.');
    zone == "#"
        || raw == "*"
        || zone == name
        || raw.starts_with('*') && !zone.is_empty() && name.ends_with(zone)
        || zone.strip_suffix(name).is_some_and(|v| v.ends_with('.'))
        || name.strip_suffix(zone).is_some_and(|v| v.ends_with('.'))
}
fn dnsmasq(d: &Value, names: &[String]) -> Check {
    if !d.is_object() || d.opt("port", "53").trim() != "53" {
        return Err(
            "AI privacy requires the router's dnsmasq on port 53 for client DNS interception."
                .into(),
        );
    }
    let file = d.s("serversfile");
    if !file.is_empty()
        && file
            != format!(
                "{}/dnsmasq.servers",
                env_or("KILLSWITCH_STATE_DIR", "/etc/prokop/killswitch")
            )
    {
        return Err("AI privacy requires the kill-switch DNS list. Another dnsmasq serversfile is already configured.".into());
    }
    for key in ["server", "prokop_server", "address", "local"] {
        for v in d.list(key) {
            let line = v.trim().to_ascii_lowercase();
            let Some((zones, _)) = line.strip_prefix('/').and_then(|s| s.rsplit_once('/')) else {
                continue;
            };
            for zone in zones.split('/') {
                if let Some(name) = names.iter().find(|name| overrides(zone, name)) {
                    return Err(format!("AI privacy conflicts with a dnsmasq {key} override for {name}. Remove the override or choose another profile."));
                }
            }
        }
    }
    Ok(())
}
pub(in crate::router) fn policies(data: &Value) -> Check {
    let settings = &data["settings"];
    let sections = data.items("sections");
    native(settings, sections)?;
    let mut previous = String::new();
    let mut assigned = HashMap::new();
    let mut names = Vec::new();
    for s in sections.iter().filter(|s| s.flag("enabled", true)) {
        let name = s.s(".name");
        if matches!(s.s("ai_privacy").as_str(), "" | "off") {
            previous = name;
            continue;
        }
        let error = |reason: &str| format!("AI privacy in rule '{name}' {reason}");
        let options = &s["__inputs"];
        let domains = options.list("privacy");
        if domains.is_empty() {
            return Err(error("requires ai_privacy=claude, codex, both or off."));
        }
        if !connection(&s.s("action")) {
            return Err(error("requires a connection rule."));
        }
        if !previous.is_empty() {
            return Err(error(&format!("must precede ordinary rules. Move it above '{previous}' and the other unprotected rules.")));
        }
        for domain in domains {
            if let Some(other) = assigned.insert(domain.clone(), name.clone()) {
                return Err(error(&format!(
                    "overlaps the profile of rule '{other}'. Choose one rule per service."
                )));
            }
            names.push(domain);
        }
        if !s.on("kill_switch") {
            return Err(error("requires the VPN kill-switch."));
        }
        if settings.on("dont_touch_dhcp") || !settings.on("__intercept") {
            return Err(error(
                "requires Prokop to manage dnsmasq and Intercept client DNS set to Auto or On.",
            ));
        }
        if !settings.s("dns_client_subnet").trim().is_empty() {
            return Err(error("requires an empty EDNS Client Subnet."));
        }
        if s.on("resolve_real_ip_for_routing") {
            return Err(error("requires Resolve real IP to be off."));
        }
        if !options.items("interfaces").is_empty() {
            return Err(error(
                "requires remote proxies only. Remove interface connections.",
            ));
        }
        if ["source_ip_cidr", "excluded_source_ip_cidr"]
            .iter()
            .any(|k| !options.items(k).is_empty())
        {
            return Err(error(
                "applies to all devices. Remove device filters or use a separate rule.",
            ));
        }
        if ["ports", "ports_text"]
            .iter()
            .any(|k| !s.s(k).trim().is_empty())
        {
            return Err(error(
                "applies to all ports. Remove port filters or use a separate rule.",
            ));
        }
    }
    if !names.is_empty() {
        dnsmasq(&data["dnsmasq"], &names)?;
    }
    Ok(())
}
