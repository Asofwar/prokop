//! Resolve against the same on-disk UCI snapshot as a pending restore.
//! Read quoted values literally, including continuation lines. Never load
//! another file into the live cursor during a simulation.
use super::*;
fn value(raw: &str) -> Option<String> {
    let mut chars = raw.chars().peekable();
    let mut quote = None;
    let mut data = String::new();
    while let Some(ch) = chars.next() {
        if quote == Some(ch) {
            quote = None
        } else if quote != Some('\'') && ch == '\\' && chars.peek().is_some() {
            data.push(chars.next()?)
        } else if quote.is_some() {
            data.push(ch)
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch)
        } else if matches!(ch, ' ' | '\t') {
            break;
        } else {
            data.push(ch)
        }
    }
    quote.is_none().then_some(data)
}
fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}
pub(in crate::router) fn parse(raw: &str) -> Vec<Value> {
    let mut sections = vec![];
    let mut lines = raw.lines();
    while let Some(line) = lines.next() {
        let line = line.trim_start();
        let Some((kind, rest)) = line.split_once([' ', '\t']) else {
            continue;
        };
        let rest = rest.trim_start();
        let (key, src) = rest.split_once([' ', '\t']).unwrap_or((rest, ""));
        let key = key.trim_matches(['\'', '"']);
        if !identifier(key) {
            continue;
        }
        if kind == "config" {
            let name = value(src.trim()).filter(|v| identifier(v));
            sections.push(json!({"type":key,"name":name,"options":{}}));
            continue;
        }
        if !matches!(kind, "option" | "list") {
            continue;
        }
        let Some(current) = sections.last_mut() else {
            continue;
        };
        let mut raw = src.trim().to_string();
        let v = loop {
            if let Some(word) = value(&raw) {
                break word;
            }
            let Some(next) = lines.next() else { break raw };
            raw.push('\n');
            raw.push_str(next)
        };
        if kind == "list" {
            array(&mut current["options"][key]).push(v.into())
        } else {
            current["options"][key] = v.into()
        }
    }
    sections
}
pub(in crate::router) fn settings(sections: &[Value]) -> &Value {
    sections
        .iter()
        .find(|v| v["type"] == "settings")
        .map_or(&Value::Null, |v| &v["options"])
}
pub(in crate::router) fn singbox(sections: &[Value]) -> Value {
    let path = settings(sections).s("config_path");
    read_json(if path.is_empty() {
        "/etc/sing-box/config.json"
    } else {
        &path
    })
}
pub(in crate::router) fn enabled(s: &Value) -> bool {
    s["options"].flag("enabled", true)
}
pub(in crate::router) fn section_for<'a>(sections: &'a [Value], tag: &str) -> Option<&'a Value> {
    if !tag.ends_with("-out")
        && !tag
            .rsplit_once("-out-")
            .is_some_and(|(_, i)| decimal(i).is_some())
    {
        return None;
    }
    sections
        .iter()
        .filter(|s| {
            s["type"] == "section"
                && enabled(s)
                && s["name"].as_str().is_some_and(|name| {
                    !name.is_empty()
                        && tag
                            .strip_prefix(name)
                            .is_some_and(|tail| tail.starts_with('-'))
                })
        })
        .max_by_key(|s| s.s("name").len())
}
pub(in crate::router) fn scope(section: &Value) -> Value {
    let mut result = json!({});
    let o = &section["options"];
    for key in [
        "domain",
        "domain_suffix",
        "domain_keyword",
        "domain_regex",
        "ip_cidr",
        "community_lists",
        "rule_set",
        "rule_set_with_subnets",
        "domain_ip_lists",
        "ports",
        "source_ip_cidr",
        "fully_routed_ips",
    ] {
        if o[key].is_null() || o[key] == "" {
            continue;
        }
        let list = o[key]
            .as_array()
            .cloned()
            .unwrap_or_else(|| o.s(key).split_whitespace().map(Value::from).collect());
        result[key] = if key == "community_lists" {
            Value::Array(list)
        } else {
            list.len().into()
        }
    }
    result
}
pub(super) fn zapret(c: &Value, sections: &[Value], outbound: &str, constants: &Value) -> Value {
    let base = constants.s("ZAPRET_ROUTE_MARK_BASE");
    let base = base
        .strip_prefix("0x")
        .and_then(|s| u64::from_str_radix(s, 16).ok())
        .or_else(|| decimal(&base))
        .unwrap_or(0x1000000);
    let queue = decimal(&constants.s("ZAPRET_QUEUE_BASE")).unwrap_or(4000);
    for o in list(&c["outbounds"]) {
        if o["tag"] != outbound || o["type"] != "direct" {
            continue;
        }
        let Some(mark) = decimal(&o.s("routing_mark")) else {
            continue;
        };
        let Some(offset) = mark
            .checked_sub(base)
            .filter(|&n| n > 0 && n <= sections.len() as u64)
        else {
            continue;
        };
        let Some(z) = sections
            .iter()
            .filter(|s| s["type"] == "section" && enabled(s) && s["options"]["action"] == "zapret")
            .nth(offset as usize - 1)
        else {
            continue;
        };
        let name = z.s("name");
        if outbound == format!("{name}-out") || outbound == format!("{name}-out-1") {
            return json!({"section":name,"index":offset,"mark":format!("0x{mark:08x}"),"mark_value":mark,"queue":queue.saturating_add(offset-1)});
        }
    }
    Value::Null
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn raw_config_preserves_quoted_content() {
        let s=parse("config section 'one'\n option label 'one'\\''s VPN' # remark\n list domain 'abc.test'\n list domain \"two.test\"\n option text 'multi\nconfig section fake\nline'\n");
        assert_eq!(s.len(), 1);
        assert_eq!(s[0]["options"]["label"], "one's VPN");
        assert_eq!(s[0]["options"]["text"], "multi\nconfig section fake\nline");
        assert_eq!(scope(&s[0])["domain"], 2);
    }
}

#[test]
fn mixed_case_zapret_flags_keep_the_route_and_queue_ordinals_in_sync() {
    let rows=parse("config section 'a'\n option action 'zapret'\n option enabled 'On'\nconfig section 'b'\n option action 'zapret'\n option enabled '1'\nconfig section 'c'\n option action 'zapret'\n option enabled 'FALSE'\nconfig section 'd'\n option action 'zapret'\n option enabled 'Yes'\n");
    for (n, tag) in ["a", "b", "d"].iter().enumerate() {
        let outbound = format!("{tag}-out");
        let config =
            json!({"outbounds":[{"type":"direct","tag":outbound,"routing_mark":0x01000001+n}]});
        let proof = zapret(&config, &rows, &outbound, &json!({}));
        assert_eq!(proof["section"], *tag);
        assert_eq!(proof["queue"], 4000 + n);
    }
}
