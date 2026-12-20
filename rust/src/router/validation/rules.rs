use super::*;

fn refer(s: &Value, c: &Value) -> Check {
    let services = c.s("COMMUNITY_SERVICES");
    let data = &s["__inputs"];
    for v in data.list("community") {
        if !references::community(&v, &services) {
            return Err(format!(
                "Invalid service in community lists: {v}. Check config and LuCI cache. Aborted."
            ));
        }
    }
    for key in ["rule_sets", "subnets"] {
        for v in data.list(key) {
            if !references::ruleset(&v, &services) {
                return Err(format!("Unknown rule set reference '{v}'. Aborted."));
            }
        }
    }
    for v in s.list("domain_ip_lists") {
        if !references::plain(&v) {
            return Err(format!("Unknown plain list reference '{v}'. Aborted."));
        }
    }
    Ok(())
}
fn conditions(s: &Value) -> bool {
    let data = &s["__inputs"];
    has_domains(data)
        || [
            "privacy",
            "ip_cidr",
            "ports",
            "community",
            "rule_sets",
            "subnets",
        ]
        .iter()
        .any(|k| !data.items(k).is_empty())
        || [
            "remote_domain_lists",
            "remote_subnet_lists",
            "domain_ip_lists",
            "fully_routed_ips",
            "ports",
        ]
        .iter()
        .any(|k| !s.s(k).trim().is_empty())
}
fn routing(action: &str) -> bool {
    connection(action)
        || matches!(
            action,
            "bypass" | "block" | "zapret" | "zapret2" | "byedpi" | "singbox_dpi"
        )
}
fn report(s: &Value) {
    let name = s.s(".name");
    for key in ["domain", "domain_keyword", "domain_regex"] {
        for v in s["__inputs"]["legacy"].list(key) {
            if v.trim().is_empty() {
                continue;
            }
            let norm = match key {
                "domain" => crate::domain::suffix(&v),
                "domain_keyword" => nft::prefixed(&format!("keyword:{v}"), key),
                _ => nft::prefixed(&format!("regex:{v}"), key),
            };
            if norm.is_none() {
                log("warn",&format!("Rule '{name}' ignores its legacy {key} value '{v}': it cannot be normalized (a comma or whitespace, or an invalid domain name). Edit the domain conditions of the rule and fix or remove the value"));
            }
        }
    }
    if routing(&s.s("action")) && !conditions(s) {
        log("warn",&format!("Rule '{name}' has no condition besides the device filter, so it matches no traffic: the device filter only narrows the other conditions. Add a domain, address, list or port condition, or use 'Forced device routing' to route all traffic of the devices"));
    }
}
fn common(s: &Value, name: &str, action: &str) -> Check {
    if action.is_empty() {
        return Err(format!("Enabled rule '{name}' has no action. Aborted."));
    }
    if action != "dns" && !routing(action) {
        return Err(format!(
            "Enabled rule '{name}' uses unsupported action '{action}'. Aborted."
        ));
    }
    for key in [
        "subnet",
        "subnet_text",
        "local_domain_lists",
        "local_subnet_lists",
    ] {
        if !s.s(key).is_empty() || !s.items(key).is_empty() {
            return Err(format!("Rule '{name}' uses the legacy option '{key}', which is no longer supported. Remove it in the rule editor (Legacy settings). Aborted."));
        }
    }
    if !s.s("scenario_group").is_empty() && action != "connection" {
        return Err(format!("Scenario group requires a connection rule: {name}"));
    }
    let v = s.s("kill_switch_dns_exempt");
    if !matches!(
        v.as_str(),
        "" | "1" | "0" | "true" | "false" | "on" | "off" | "yes" | "no"
    ) {
        return Err(format!(
            "Invalid kill_switch_dns_exempt value '{v}' in rule '{name}'. Use 0 or 1. Aborted."
        ));
    }
    for key in DEVICES {
        if let Some(value) = s["__inputs"]["devices"][key].items("invalid_macs").first() {
            let v = text(value);
            return Err(format!("Rule '{name}' has an invalid device MAC address '{v}' in {key}: use six hex pairs (aa:bb:cc:dd:ee:ff) of a unicast address. Aborted."));
        }
    }
    if action != "dns" {
        for v in s.list("ports") {
            if crate::files::normalize_port(&v).is_none() {
                return Err(format!("Invalid port condition '{v}' in rule '{name}'. Use a single port or range like 80 or 1000-2000. Aborted."));
            }
        }
    }
    Ok(())
}
fn domains(s: &Value, name: &str) -> Check {
    let advice = "Use plain domains or full:, keyword:, regex: prefixes. Aborted.";
    let text = |key: &str| {
        if references::domains(&s.s(key)) {
            Ok(())
        } else {
            Err(format!(
                "Invalid domain conditions in rule '{name}'. {advice}"
            ))
        }
    };
    text("domain")?;
    for v in s.list("domain_suffix") {
        if !references::domain(&v) {
            return Err(format!(
                "Invalid domain condition '{v}' in rule '{name}'. {advice}"
            ));
        }
    }
    text("domain_suffix_text")
}
pub(super) fn check(
    data: &Value,
    providers: &Value,
    dns: &dns::Dns<'_>,
    mut version: Option<String>,
) -> Check {
    let c = &data["constants"];
    let sections = data
        .items("sections")
        .iter()
        .filter(|s| s.flag("enabled", true));
    for s in sections.clone() {
        report(s)
    }
    for s in sections {
        let name = s.s(".name");
        let action = s.s("action");
        common(s, &name, &action)?;
        match action.as_str() {
            "dns" => dns.rule(s)?,
            "byedpi" | "zapret" | "zapret2" => {
                if !providers.on(&action) {
                    refer(s, c)?;
                    continue;
                }
                actions::provider(&action, s, c)?;
            }
            "singbox_dpi" => {
                if s.on("mixed_proxy_enabled") {
                    return Err(format!("Rule '{name}' (DPI bypass by sing-box) does not support the mixed proxy inbound. Turn the mixed proxy off or choose another action. Aborted."));
                }
                actions::dpi(
                    s,
                    &name,
                    version.get_or_insert_with(|| requirements::Version::detect(c).name),
                )?;
            }
            kind if connection(kind) => {
                selectors::check(s, &name)?;
                actions::sources(s, &name)?;
                actions::jsons(s, &name)?;
            }
            _ => {}
        }
        domains(s, &name)?;
        refer(s, c)?;
        if connection(&action) && !references::has_sources(s) {
            return Err(format!("Connection rule '{name}' has no connection. Add a connection URL, a subscription, a network interface or a JSON outbound under 'Where to', or disable the rule. Aborted."));
        }
    }
    Ok(())
}
