//! Compatibility CLI and the normalized port lists used by all nft sets.
use super::*;
use crate::{domain, files, ip};
use std::collections::HashSet;

pub(in crate::router) fn tokens(input: &str, space: bool) -> Vec<String> {
    input
        .lines()
        .flat_map(|line| {
            let line = line.split_once("//").map_or(line, |v| v.0);
            let line = line.split_once('#').map_or(line, |v| v.0);
            line.split(move |c| c == ',' || (space && c == ' '))
        })
        .map(|s| s.replace('\r', "").trim_ascii().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

pub(in crate::router) fn ports(list: &str, raw: &str) -> String {
    let mut seen = HashSet::new();
    let text = tokens(raw, true);
    list.split_ascii_whitespace()
        .chain(text.iter().map(String::as_str))
        .filter_map(files::normalize_port)
        .filter(|s| seen.insert(s.clone()))
        .collect::<Vec<_>>()
        .join(",")
}

fn filter(s: &str, kind: &str) -> Option<String> {
    match kind {
        "domains" => domain::suffix(s),
        "subnets" => ip::list_family(s).map(|_| s.to_owned()),
        _ => Some(s.to_owned()),
    }
}

fn legacy(args: &[&str]) -> String {
    let (kind, text, list) = (arg(args, 0), arg(args, 3), arg(args, 4));
    let input = if arg(args, 1) == "1" || arg(args, 2) == "1" || list.is_empty() {
        text
    } else if kind == "subnets" {
        list
    } else {
        return list.replace(' ', ",");
    };
    tokens(input, matches!(kind, "domains" | "subnets"))
        .iter()
        .filter_map(|s| filter(s, kind))
        .collect::<Vec<_>>()
        .join(",")
}

// Only translate Unicode labels in a domain regex. Escapes and character
// classes are regex syntax, not IDN labels.
fn regex_labels(s: &str) -> Option<String> {
    let mut out = String::new();
    let (mut escaped, mut class, mut label) = (false, false, String::new());
    let flush = |out: &mut String, label: &mut String| -> Option<()> {
        if label.is_ascii() {
            out.push_str(label);
        } else {
            out.push_str(&domain::suffix(label)?);
        }
        label.clear();
        Some(())
    };
    for c in s.chars() {
        if !escaped && !class && (c.is_ascii_alphanumeric() || c == '-' || !c.is_ascii()) {
            label.push(c);
            continue;
        }
        flush(&mut out, &mut label)?;
        out.push(c);
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '[' {
            class = true;
        } else if c == ']' {
            class = false;
        }
    }
    flush(&mut out, &mut label)?;
    Some(out)
}

pub(in crate::router) fn domain_value(body: &str, key: &str) -> Option<String> {
    let body = if key == "domain_regex" {
        body
    } else {
        body.trim_ascii()
    };
    if body.bytes().any(|b| b == b',' || b.is_ascii_whitespace()) {
        return None;
    }
    match key {
        "domain" | "domain_suffix" => domain::suffix(body),
        "domain_keyword" if body.is_empty() => None,
        "domain_keyword" if body.is_ascii() => Some(body.to_ascii_lowercase()),
        "domain_keyword" if !body.starts_with('.') => domain::suffix(body),
        "domain_regex" => regex_labels(body),
        _ => None,
    }
}

pub(in crate::router) fn combined_domain(value: &str) -> Option<(&'static str, String)> {
    let value = value.trim_ascii();
    let Some((prefix, mut body)) = value.split_once(':') else {
        return domain::suffix(value).map(|v| ("domain_suffix", v));
    };
    let key = match prefix.to_ascii_lowercase().as_str() {
        "full" => "domain",
        "keyword" => "domain_keyword",
        "regex" => "domain_regex",
        _ => return None,
    };
    body = body.trim_ascii();
    while let Some((next, rest)) = body.split_once(':') {
        if !next.eq_ignore_ascii_case(prefix) {
            break;
        }
        body = rest.trim_ascii();
    }
    if body.is_empty() {
        return None;
    }
    domain_value(body, key).map(|s| (key, s))
}

pub(in crate::router) fn prefixed(value: &str, key: &str) -> Option<String> {
    combined_domain(value).and_then(|(k, s)| (k == key).then_some(s))
}

fn combined(s: &str, key: &str, text: bool) -> String {
    let fields = if text {
        tokens(s, true)
    } else {
        s.split(',').map(str::to_string).collect()
    };
    fields
        .iter()
        .filter_map(|s| prefixed(s, key))
        .collect::<Vec<_>>()
        .join(",")
}
pub(super) fn condition(args: &[&str]) -> String {
    let key = arg(args, 0);
    let mut fields = Vec::new();
    if matches!(
        key,
        "domain" | "domain_suffix" | "domain_regex" | "domain_keyword"
    ) {
        fields.push(combined(arg(args, 6), key, true));
        fields.push(combined(&arg(args, 7).replace(' ', ","), key, false));
    }
    if key != "domain_suffix" {
        fields.push(legacy(args.get(1..).unwrap_or_default()));
    }
    fields.retain(|s| !s.is_empty());
    fields.join(",")
}

fn split_file(args: &[&str]) -> Result<u8> {
    let data = files::split(arg(args, 0).as_ref()).map_err(|_| Failure(1, String::new()))?;
    for (i, key) in [(1, "domains"), (2, "subnets")] {
        checked_file(arg(args, i), data[key].as_str().unwrap_or_default())?;
    }
    Ok(0)
}

pub(super) fn action(mode: &str, args: &[&str]) -> Result<u8> {
    let (s, key) = (arg(args, 0), arg(args, 1));
    let response = match mode {
        "cache-path" => {
            if s != "1"
                || key.is_empty()
                || args.len() != 6
                || args[2..].iter().any(|v| {
                    v.is_empty() || !v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                })
            {
                return Ok(1);
            }
            format!("{key}/{}", args[2..].join("_"))
        }
        "text-list-to-csv" => tokens(s, key == "comma-space").join(","),
        "csv-to-json-array" => {
            if s.is_empty() {
                "[]".into()
            } else {
                json!(s.split(',').collect::<Vec<_>>()).to_string()
            }
        }
        "list-value-to-csv" => s.replace(' ', ","),
        "csv-list-contains" => {
            return Ok(u8::from(key.is_empty() || !s.split(',').any(|v| v == key)))
        }
        "combined-domain-text-csv" | "combined-domain-csv" => {
            combined(s, key, mode == "combined-domain-text-csv")
        }
        "legacy-condition-csv" => legacy(args),
        "rule-condition-csv" => condition(args),
        "domain-subnet-text-csv" | "domain-subnet-file-csv" => {
            if !matches!(key, "domains" | "subnets") {
                return Ok(1);
            }
            let items = if mode == "domain-subnet-text-csv" {
                tokens(s, true)
            } else {
                fs::read_to_string(s)?
                    .lines()
                    .map(|v| {
                        let v = v.split_once("//").map_or(v, |p| p.0);
                        v.split_once('#')
                            .map_or(v, |p| p.0)
                            .replace('\r', "")
                            .trim_ascii()
                            .to_owned()
                    })
                    .collect()
            };
            items
                .iter()
                .filter_map(|v| filter(v, key))
                .collect::<Vec<_>>()
                .join(",")
        }
        "split-domain-subnet-file" => return split_file(args),
        "normalize-port-condition-for-nft" => {
            files::normalize_port(s).ok_or_else(|| Failure(1, String::new()))?
        }
        "rule-ports-csv" => ports(s, key),
        "csv-to-lines-file" => {
            checked_file(key, s.replace(',', "\n") + "\n")?;
            return Ok(0);
        }
        _ => return Err(Failure(1, "Usage: nft/apply.uc <operation> ...".into())),
    };
    if !response.is_empty() {
        println!("{response}");
    }
    Ok(0)
}
