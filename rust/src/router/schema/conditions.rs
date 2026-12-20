//! Canonicalize legacy UCI lists, text options and combined domain rules.
//! A list named domain is exact; a scalar domain is suffix-based by default.
use super::*;

pub(super) fn legacy_values(s: &Value, key: &str) -> Vec<String> {
    if !s.on("conditions_text_mode") && !s.on(&format!("{key}_text_mode")) {
        if !s.items(key).is_empty() {
            return strings(&s[key]);
        }
        if key != "domain" && !s[key].is_array() {
            let tokens = nft::tokens(&s.s(key), true);
            if !tokens.is_empty() {
                return tokens;
            }
        }
    }
    nft::tokens(&s.s(&format!("{key}_text")), true)
}

pub(super) fn domains(s: &Value, validation: bool) -> (Value, Value) {
    let mut result = json!({"domain":[],"domain_suffix":[],"domain_keyword":[],"domain_regex":[]});
    let mut raw = Value::Null;
    for key in ["domain", "domain_keyword", "domain_regex"] {
        let values = legacy_values(s, key);
        for item in &values {
            if let Some(v) = nft::domain_value(item, key) {
                array(&mut result[key]).push(v.into())
            }
        }
        if validation {
            raw[key] = values.into()
        }
    }
    for key in ["domain", "domain_suffix_text", "domain_suffix"] {
        if key == "domain" && s[key].is_array() {
            continue;
        }
        let tokens = if key == "domain_suffix" {
            s.list(key)
        } else {
            nft::tokens(&s.s(key), true)
        };
        for item in tokens {
            if let Some((field, value)) = nft::combined_domain(&item) {
                array(&mut result[field]).push(value.into())
            }
        }
    }
    (result, raw)
}

pub(super) fn has_dns(s: &Value) -> bool {
    (s["dns_mode"] == "native" && !s.s("remote_domain_lists").is_empty())
        || !s.s("domain_ip_lists").is_empty()
        || ["community_lists", "rule_set", "rule_set_with_subnets"]
            .iter()
            .any(|k| !s.list(k).is_empty())
        || ["domain", "domain_suffix"]
            .iter()
            .any(|k| !nft::condition(s, k, "domains").is_empty())
        || ["domain_keyword", "domain_regex"]
            .iter()
            .any(|k| !nft::condition(s, k, "generic").is_empty())
}

pub(super) fn devices(items: &[String]) -> Value {
    let (mut ips, mut macs, mut invalid) = (vec![], vec![], vec![]);
    for item in items
        .iter()
        .map(|s| s.trim_ascii())
        .filter(|s| !s.is_empty())
    {
        let looks_like = item.len() == 17
            && item.bytes().enumerate().all(|(i, b)| {
                if i % 3 == 2 {
                    matches!(b, b':' | b'-')
                } else {
                    b.is_ascii_hexdigit()
                }
            });
        if !looks_like {
            ips.push(item)
        } else if let Some(mac) = network::mac(item) {
            if !macs.contains(&mac) {
                macs.push(mac)
            }
        } else {
            invalid.push(item)
        }
    }
    json!({"ips":ips,"macs":macs,"invalid_macs":invalid})
}

pub(super) fn private_domains(s: &Value) -> Value {
    let mut domains = Vec::new();
    let profile = s.s("ai_privacy");
    if matches!(profile.as_str(), "claude" | "both") {
        domains.extend([
            "anthropic.com",
            "claude.ai",
            "claude.com",
            "claudeusercontent.com",
        ]);
    }
    if matches!(profile.as_str(), "codex" | "both") {
        domains.extend([
            "openai.com",
            "chatgpt.com",
            "oaistatic.com",
            "oaiusercontent.com",
            "oaistatsig.com",
            "cdn.openaimerge.com",
        ]);
    }
    domains.into()
}

pub(super) fn community_nft(s: &Value) -> String {
    s.s("community_lists")
        .split_ascii_whitespace()
        .filter(|k| {
            matches!(
                *k,
                "twitter"
                    | "meta"
                    | "telegram"
                    | "cloudflare"
                    | "hetzner"
                    | "ovh"
                    | "digitalocean"
                    | "cloudfront"
                    | "discord"
                    | "roblox"
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn intercept(settings: &Value, sections: &[Value]) -> bool {
    let mode = settings.s("intercept_client_dns");
    yes(&mode)
        || (mode.eq_ignore_ascii_case("auto")
            && sections.iter().any(|s| {
                bool_default(s, "enabled", true)
                    && connection(&s.s("action"))
                    && s.on("kill_switch")
            }))
}

pub(super) fn exclusions(settings: &Value) -> Value {
    let k = "intercept_client_dns_exclude";
    let items = if settings[k].is_array() {
        strings(&settings[k])
    } else {
        settings
            .s(k)
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect()
    };
    let mut excluded = json!({"v4":[],"v6":[]});
    for item in items {
        let item = item.trim_ascii();
        if !crate::ip::nft(item) {
            continue;
        }
        let key = if item.contains(':') { "v6" } else { "v4" };
        let value = Value::String(item.to_ascii_lowercase());
        let list = array(&mut excluded[key]);
        if !list.contains(&value) {
            list.push(value)
        }
    }
    excluded
}

pub(super) fn alice(settings: &Value, nft: bool) -> Value {
    let list = |name| {
        settings
            .list(name)
            .into_iter()
            .map(|s| s.trim_ascii().to_owned())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
    };
    let interfaces = list("alice_interfaces");
    let mut result = json!({"enabled":settings.on("alice_mode_enabled"),"list_mode":if settings["alice_list_mode"]=="deny"{"deny"}else{"allow"},
        "ips":list("alice_ips"),"macs":list("alice_macs").into_iter().map(|s|s.to_ascii_lowercase()).collect::<Vec<_>>(),
        "interfaces":interfaces});
    if nft {
        let mut elements = vec![];
        for name in &interfaces {
            let covered = interfaces.iter().any(|other| {
                other != name && other.strip_suffix('*').is_some_and(|p| name.starts_with(p))
            });
            if !covered && !elements.contains(&name) {
                elements.push(name)
            }
        }
        result["interfaces_nft"] = json!(elements)
    }
    result
}
