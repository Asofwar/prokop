use super::*;
use providers::validation::{check, normalize};

pub(super) fn provider(kind: &str, s: &Value, c: &Value) -> Check {
    let name = s.s(".name");
    let (key, default, display, label) = match kind {
        "zapret" => ("nfqws_opt", "ZAPRET_DEFAULT_NFQWS_OPT", "Zapret", "NFQWS"),
        "zapret2" => (
            "nfqws2_opt",
            "ZAPRET2_DEFAULT_NFQWS2_OPT",
            "Zapret2",
            "NFQWS2",
        ),
        _ => ("byedpi_cmd_opts", "BYEDPI_DEFAULT_CMD_OPTS", "ByeDPI", ""),
    };
    let raw = normalize(&s.s(key), &c.s(default));
    let legacy = if kind == "zapret" {
        c.s("ZAPRET_LEGACY_DEFAULT_NFQWS_OPT")
    } else {
        String::new()
    };
    let result = check(kind, &raw, &legacy);
    if !result.on("valid") {
        let message = result.s("message");
        if kind == "byedpi" {
            return Err(format!(
                "Invalid ByeDPI strategy for rule '{name}': {message}"
            ));
        }
        return Err(format!(
            "{display} rule '{name}' uses invalid {label} strategy: {message} Aborted."
        ));
    }
    Ok(())
}
fn major_minor(version: &str) -> Option<(u64, u64)> {
    let (major, rest) = version
        .strip_prefix('v')
        .unwrap_or(version)
        .split_once('.')?;
    let (minor, _) = rest.split_once('.')?;
    Some((decimal(major)?, decimal(minor)?))
}
pub(super) fn dpi(s: &Value, name: &str, version: &str) -> Check {
    let mode = s.s("singbox_dpi_fragment");
    let mode = match mode.trim() {
        "" => "off",
        v => v,
    };
    let sni = s.s("singbox_dpi_spoof_sni");
    let sni = sni.trim();
    let method = s.s("singbox_dpi_spoof_method");
    let method = method.trim();
    let ver = major_minor(version);
    if !matches!(mode, "off" | "tcp" | "record" | "both") {
        return Err(format!("Rule '{name}': unknown sing-box TLS fragmentation mode '{mode}'. Use off, tcp, record or both. Aborted."));
    }
    if mode == "off" && sni.is_empty() {
        return Err(format!("Rule '{name}' (DPI bypass by sing-box) has neither TLS fragmentation nor TLS spoof turned on. Choose at least one or another action. Aborted."));
    }
    let delay = s.s("singbox_dpi_fragment_fallback_delay");
    let delay = delay.trim();
    if !delay.is_empty() {
        if !matches!(mode, "tcp" | "both") {
            return Err(format!("Rule '{name}': the TLS fragmentation fallback delay applies to TCP segment fragmentation only. Clear it or choose TCP segments. Aborted."));
        }
        if !generator::fragment_delay(delay) {
            return Err(format!("Rule '{name}': TLS fragmentation fallback delay '{delay}' is invalid. Use a whole number of ms or s from 1ms to 10s, e.g. 500ms. Aborted."));
        }
    }
    if mode != "off" && ver.is_some_and(|n| n < (1, 12)) {
        return Err(format!("Rule '{name}': TLS fragmentation by sing-box needs sing-box 1.12.0 or newer, the installed sing-box is {version}. Update sing-box or choose another action. Aborted."));
    }
    if sni.is_empty() {
        if !method.is_empty() {
            return Err(format!("Rule '{name}': a TLS spoof method is set without a TLS spoof domain. Enter the domain or clear the method. Aborted."));
        }
        return Ok(());
    }
    if !generator::sni_valid(sni) {
        return Err(format!("Rule '{name}': TLS spoof domain '{sni}' is not a valid host name. Enter a domain in lower case such as example.com, without a scheme, port or path. Aborted."));
    }
    if !method.is_empty() && !generator::spoof_method(method) {
        return Err(format!("Rule '{name}': unknown TLS spoof method '{method}'. Use one of wrong-sequence, wrong-checksum, wrong-ack, wrong-md5, wrong-timestamp. Aborted."));
    }
    match ver{
        None=>Err(format!("Rule '{name}': TLS spoof needs sing-box 1.14.0 or newer and the installed sing-box version is unknown. Clear the TLS spoof domain or check the sing-box installation. Aborted.")),
        Some(v) if v<(1,14)=>Err(format!("Rule '{name}': TLS spoof needs sing-box 1.14.0 or newer, the installed sing-box is {version}. Update sing-box or clear the TLS spoof domain. Aborted.")),
        _=>Ok(())
    }
}
fn parse(raw: &str) -> Option<Value> {
    serde_json::from_str::<Value>(raw)
        .ok()
        .filter(|v| v["type"].as_str().is_some_and(|s| !s.trim().is_empty()))
}
pub(super) fn jsons(s: &Value, name: &str) -> Check {
    let data = &s["__inputs"];
    let require_tag = !s.list("outbound_jsons").is_empty();
    let mut tags = std::collections::HashSet::new();
    for value in data.items("jsons") {
        let raw = text(value);
        if raw.is_empty() {
            return Err(format!(
                "Connection rule '{name}' has empty JSON outbound. Aborted."
            ));
        }
        let v=parse(&raw).ok_or_else(||format!("Connection rule '{name}' must contain valid sing-box outbound JSON objects with a type field. Aborted."))?;
        if !data.items("privacy").is_empty() && !generator::privacy_node(&v) {
            return Err(format!("AI privacy in rule '{name}' requires remote proxy JSON outbounds or explicit groups. Check for Direct, SOCKS4 or unsupported nodes. Aborted."));
        }
        let tag = v.s("tag");
        let tag = tag.trim();
        if tag.is_empty() && require_tag {
            return Err(format!(
                "Connection rule '{name}' has JSON outbound without a non-empty tag. Aborted."
            ));
        }
        if !tag.is_empty() && !tags.insert(tag.to_owned()) {
            return Err(format!(
                "Connection rule '{name}' has duplicate JSON outbound tag '{tag}'. Aborted."
            ));
        }
    }
    if s["action"] == "outbound" {
        let raw = s.s("outbound_json");
        if raw.is_empty() {
            return Err(format!(
                "JSON outbound rule '{name}' has empty outbound_json. Aborted."
            ));
        }
        if parse(&raw).is_none() {
            return Err(format!("JSON outbound rule '{name}' must contain a valid sing-box outbound JSON object with a type field. Aborted."));
        }
    }
    Ok(())
}
pub(super) fn sources(s: &Value, name: &str) -> Check {
    for src in s["__inputs"].items("sources") {
        let url = src.s("id");
        if url.contains('|') {
            return Err("Invalid subscription URL: Configure User-Agent in the subscription item settings. Aborted.".into());
        }
        let parsed = crate::subscription::metadata::source(&url);
        if !parsed["entry"].on("valid") {
            let error = parsed["entry"].s("error");
            return Err(format!("Invalid subscription URL: {error}. Aborted."));
        }
        if src
            .s("configured_user_agent")
            .bytes()
            .any(|b| b.is_ascii_control())
        {
            log("warn",&format!("User-Agent of a subscription source in rule '{name}' contains control characters and is not sent; the automatic User-Agent profiles are used"));
        }
        let limit = src.s("max_nodes_option");
        if !limit.trim().is_empty()
            && (limit.trim().len() > 6 || !matches!(decimal(limit.trim()), Some(0..=100000)))
        {
            return Err(format!("Invalid server limit '{limit}' of a subscription in rule '{name}': use a whole number from 0 (no limit) to 100000. Aborted."));
        }
        if src.on("update_enabled") && !src.s("update_interval").is_empty() {
            required(
                &src.s("update_interval"),
                &format!("rule.{name}.subscription_update_interval"),
            )?;
        }
    }
    Ok(())
}

#[test]
fn tls_fragmentation_checks_feature_and_version_together() {
    let tcp = json!({"singbox_dpi_fragment":"tcp"});
    let current = "1.14.2";
    assert!(dpi(&tcp, "r", "1.11.15").is_err());
    assert!(dpi(&tcp, "r", "1.12.0").is_ok());
    let spoof = json!({"singbox_dpi_spoof_sni":"vk.com"});
    for old in ["", "1.13.4"] {
        assert!(dpi(&spoof, "r", old).is_err());
    }
    for method in [
        "wrong-sequence",
        "wrong-checksum",
        "wrong-ack",
        "wrong-md5",
        "wrong-timestamp",
    ] {
        let mut s = spoof.clone();
        s["singbox_dpi_spoof_method"] = method.into();
        assert!(dpi(&s, "r", current).is_ok(), "{method}");
    }
    for s in [
        json!({}),
        json!({"singbox_dpi_fragment":"tcp","singbox_dpi_fragment_fallback_delay":"1min"}),
        json!({"singbox_dpi_spoof_sni":"VK.com"}),
        json!({"singbox_dpi_fragment":"record","singbox_dpi_spoof_method":"wrong-ack"}),
    ] {
        assert!(dpi(&s, "r", current).is_err(), "{s}");
    }
}
