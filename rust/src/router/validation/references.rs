use super::*;
use std::collections::{HashMap, HashSet};

pub(super) fn regex(pattern: &str) -> bool {
    // regex-lite shares the generator's matching dialect. Reject Rust-only
    // group flags: sing-box ultimately compiles these expressions with Go.
    let mut class = false;
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            ']' => class = false,
            '[' => class = true,
            '(' if !class && chars.peek() == Some(&'?') => {
                let mut rest = chars.clone();
                rest.next();
                if rest.peek() == Some(&'P') {
                    rest.next();
                }
                if rest.peek() == Some(&'<') {
                    rest.next();
                    if !rest
                        .next()
                        .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
                    {
                        return false;
                    }
                    if rest.find(|c| !c.is_ascii_alphanumeric() && *c != '_') != Some('>') {
                        return false;
                    }
                } else if !matches!(
                    rest.find(|c| !matches!(c, 'i' | 'm' | 's' | 'U' | '-')),
                    Some(':' | ')')
                ) {
                    return false;
                }
            }
            _ => {}
        }
    }
    regex_lite::Regex::new(pattern).is_ok()
}

pub(super) fn country(s: &str) -> bool {
    s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic())
}
pub(super) fn domain(s: &str) -> bool {
    let s = s.trim_ascii();
    if s.is_empty() {
        return true;
    }
    let key = match s.split_once(':') {
        None => "domain_suffix",
        Some((prefix, _)) => match prefix.to_ascii_lowercase().as_str() {
            "full" => "domain",
            "keyword" => "domain_keyword",
            "regex" => "domain_regex",
            _ => return false,
        },
    };
    nft::prefixed(s, key).is_some_and(|v| key != "domain_regex" || regex(&v))
}
pub(super) fn domains(s: &str) -> bool {
    nft::tokens(s, true).iter().all(|s| domain(s))
}
pub(super) fn community(s: &str, services: &str) -> bool {
    services.split_ascii_whitespace().any(|name| name == s)
}
fn remote(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}
pub(super) fn ruleset(s: &str, services: &str) -> bool {
    s.is_empty()
        || remote(s)
        || community(s, services)
        || s.starts_with('/') && (s.ends_with(".json") || s.ends_with(".srs"))
}
pub(super) fn plain(s: &str) -> bool {
    s.is_empty() || remote(s) || s.starts_with('/') && s.ends_with(".lst")
}

pub(super) fn flag(s: &str) -> bool {
    matches!(s, "true" | "1")
}
pub(super) fn parse(raw: &str) -> Vec<Value> {
    raw.lines()
        .filter(|s| !s.trim().is_empty())
        .map(|line| {
            let line = line.replace('\r', "");
            let fields: Vec<_> = line.split('\t').collect();
            let on = flag(arg(&fields, 3));
            json!({".name":arg(&fields,0),"enabled":flag(arg(&fields,1)),
            "action":arg(&fields,2),"outbound_detour_enabled":on,
            "outbound_detour_section":arg(&fields,4),"__inputs":{"has_sources":on}})
        })
        .collect()
}

// Walk each edge once. Errors are still emitted in section order, even
// for a chain which only leads into somebody else's cycle.
fn cycles<'a>(by_name: &HashMap<&'a str, &Value>) -> HashSet<&'a str> {
    let mut done = HashSet::new();
    let mut result = HashSet::new();
    for &start in by_name.keys() {
        if done.contains(start) {
            continue;
        }
        let mut path = Vec::new();
        let mut at = start;
        while let Some(row) = by_name.get(at) {
            if !done.insert(at) {
                if let Some(i) = path.iter().position(|&n| n == at) {
                    result.extend(path[i..].iter().copied());
                }
                break;
            }
            path.push(at);
            if !row.flag("enabled", true)
                || !row.on("outbound_detour_enabled")
                || !connection(&row.s("action"))
            {
                break;
            }
            let Some((next, _)) = by_name.get_key_value(row.s("outbound_detour_section").as_str())
            else {
                break;
            };
            at = next;
        }
    }
    result
}
pub(super) fn detours(rows: &[Value]) -> Check {
    let by_name: HashMap<_, _> = rows
        .iter()
        .filter_map(|s| Some((s[".name"].as_str().filter(|v| !v.is_empty())?, s)))
        .collect();
    let loops = cycles(&by_name);
    for s in rows
        .iter()
        .filter(|s| s.flag("enabled", true) && s.on("outbound_detour_enabled"))
    {
        let name = s.s(".name");
        let action = s.s("action");
        let to = s.s("outbound_detour_section");
        let target = by_name.get(to.as_str());
        let prefix = format!("Outbound cascade for rule '{name}'");
        let error = if !connection(&action) {
            format!("Outbound cascade is supported only for Connection rules, but rule '{name}' uses action '{action}'.")
        } else if to.is_empty() {
            format!("Outbound cascade is enabled for rule '{name}', but no intermediate rule is selected.")
        } else if to == name {
            format!("{prefix} cannot point to itself.")
        } else if let Some(dst) = target {
            if !dst.flag("enabled", true) {
                format!("{prefix} references disabled rule '{to}'.")
            } else if !connection(&dst.s("action")) {
                format!("{prefix} references rule '{to}', but it is not a Connection rule.")
            } else if loops.contains(name.as_str()) {
                format!("{prefix} creates a cycle through '{to}'.")
            } else {
                continue;
            }
        } else {
            format!("{prefix} references missing rule '{to}'.")
        };
        return Err(format!(
            "{error} Clear the cascade setting of rule '{name}' in the rule editor. Aborted."
        ));
    }
    Ok(())
}

pub(super) fn available(action: &str, providers: &Value) -> bool {
    connection(action) || matches!(action, "byedpi" | "zapret" | "zapret2") && providers.on(action)
}
pub(super) fn has_sources(s: &Value) -> bool {
    let data = &s["__inputs"];
    data.on("has_sources")
        || ["urls", "interfaces", "jsons", "sources"]
            .iter()
            .any(|key| !data.items(key).is_empty())
}
pub(super) fn download(target: &str, providers: &Value, sections: &[Value]) -> Check {
    if target.is_empty() {
        return Err("Downloading external resources through a section is enabled, but no download section is selected. Aborted.".into());
    }
    let mut found = None;
    let (mut enabled, mut outbound) = (false, false);
    for s in sections.iter().filter(|s| s.s(".name") == target) {
        found = Some(s);
        if s.flag("enabled", true) {
            enabled = true;
            let action = s.s("action");
            outbound |= available(&action, providers);
        }
    }
    if !enabled {
        let what = if found.is_none() {
            "missing"
        } else {
            "disabled"
        };
        return Err(format!("Downloading external resources through a section references {what} rule '{target}'. Select an enabled rule that can provide an outbound or disable the option. Aborted."));
    }
    if !outbound {
        return Err(format!("Downloading external resources through a section references rule '{target}', but it cannot provide an outbound. Select an enabled Connection, Zapret, Zapret2, or ByeDPI rule with its provider installed, or disable the option. Aborted."));
    }
    if found.is_some_and(|s| connection(&s.s("action")) && !has_sources(s)) {
        return Err(format!("Downloading external resources through section '{target}' is enabled, but that Connection rule has no proxy source. Add a subscription, manual proxy link, interface, or JSON outbound, or disable download-through-section. Aborted."));
    }
    Ok(())
}
pub(super) fn routes(settings: &Value, providers: &Value, sections: &[Value]) -> Check {
    for purpose in ["lists", "components"] {
        let key = format!("download_{purpose}_via_proxy");
        if settings.on(&key) {
            let mut name = settings.s(&format!("{key}_section"));
            if name.is_empty() {
                name = settings.s("download_lists_via_proxy_section");
            }
            download(&name, providers, sections)?;
        }
    }
    detours(sections)?;
    for s in sections.iter().filter(|s| s.flag("enabled", true)) {
        for src in s["__inputs"].items("sources") {
            let name = src.s("download_section");
            if name.is_empty() {
                continue;
            }
            if name == s.s(".name") {
                return Err(format!("Subscription source in rule '{name}' cannot be downloaded through the same rule. Select another rule or disable download-through-section. Aborted."));
            }
            download(&name, providers, sections)?;
        }
    }
    Ok(())
}
