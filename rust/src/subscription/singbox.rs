use super::xray;
use crate::{
    as_string,
    links::{placeholder, xhttp},
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Default)]
pub(super) struct Feed {
    pub nodes: Vec<Value>,
    pub skipped: usize,
    pub placeholders: usize,
}

fn kind(node: &Value, expected: &str) -> bool {
    node["type"]
        .as_str()
        .is_some_and(|name| name.eq_ignore_ascii_case(expected))
}

fn normalize(node: &mut Value) {
    if kind(node, "hysteria2") {
        if !node["tls"].is_object() {
            node["tls"] = json!({});
        }
        node["tls"]["enabled"] = true.into();
        if !node["tls"]["utls"].is_null() {
            node["tls"].as_object_mut().unwrap().shift_remove("utls");
        }
    }
    if node["transport"]["type"] == "xhttp" {
        let t = &mut node["transport"];
        t["x_padding_bytes"] =
            xhttp::range(&t["x_padding_bytes"], true).unwrap_or_else(|| json!("100-1000"));
        if xhttp::present(&t["sc_max_each_post_bytes"]) {
            t["sc_max_each_post_bytes"] =
                xhttp::range(&t["sc_max_each_post_bytes"], true).unwrap_or_else(|| json!(1000000));
        }
    }
}

fn candidates(mut value: Value) -> Vec<Value> {
    let converted = xray::convert_configs(&value);
    if !converted.is_empty() {
        return converted;
    }
    let mut nodes = match value {
        Value::Array(items) => items,
        _ if value["outbounds"].is_array() => {
            std::mem::take(value["outbounds"].as_array_mut().unwrap())
        }
        _ if value["type"].is_string() => vec![value],
        _ => Vec::new(),
    };
    nodes.retain(Value::is_object);
    let mut references = HashSet::new();
    for node in &mut nodes {
        normalize(node);
        if kind(node, "urltest") {
            for member in node["outbounds"].as_array().into_iter().flatten() {
                references.insert(as_string(member).into_owned());
            }
        }
        if !node["detour"].is_null() {
            references.insert(as_string(&node["detour"]).into_owned());
        }
    }
    references.remove("");
    for node in &mut nodes {
        if kind(node, "urltest") {
            node["__prokop_allow_group"] = true.into();
        } else if references.contains(as_string(&node["tag"]).as_ref()) {
            node["__prokop_hidden"] = true.into();
        }
    }
    nodes
}

// Removing an expired endpoint can invalidate a chain of detours or leave
// a group empty. Walk reverse references so even a reversed chain is linear.
pub(super) fn convert(value: Value) -> Feed {
    let mut nodes = candidates(value);
    let mut queue = VecDeque::new();
    let mut removed = vec![false; nodes.len()];
    for (i, node) in nodes.iter().enumerate() {
        if node["server"].as_str().is_some_and(placeholder) {
            removed[i] = true;
            queue.push_back(i);
        }
    }
    let placeholders = queue.len();
    if placeholders == 0 {
        return Feed {
            nodes,
            ..Feed::default()
        };
    }
    let mut refs: HashMap<String, Vec<(usize, bool)>> = HashMap::new();
    let mut remaining = vec![0; nodes.len()];
    for (i, node) in nodes.iter().enumerate().filter(|(i, _)| !removed[*i]) {
        let detour = as_string(&node["detour"]);
        if !detour.is_empty() {
            refs.entry(detour.into_owned()).or_default().push((i, true));
        }
        for member in node["outbounds"].as_array().into_iter().flatten() {
            refs.entry(as_string(member).into_owned())
                .or_default()
                .push((i, false));
            remaining[i] += 1;
        }
    }
    let mut dropped = HashSet::new();
    let mut skipped = 0;
    while let Some(i) = queue.pop_front() {
        for key in ["tag", "remark"] {
            let name = as_string(&nodes[i][key]);
            if name.is_empty() || !dropped.insert(name.clone().into_owned()) {
                continue;
            }
            for (j, detour) in refs.remove(name.as_ref()).unwrap_or_default() {
                if removed[j] {
                    continue;
                }
                if !detour {
                    remaining[j] -= 1;
                    if remaining[j] != 0 {
                        continue;
                    }
                }
                skipped += 1;
                removed[j] = true;
                queue.push_back(j);
            }
        }
    }
    let nodes = nodes
        .drain(..)
        .enumerate()
        .filter_map(|(i, mut node)| {
            if removed[i] {
                return None;
            }
            if let Some(members) = node.get_mut("outbounds").and_then(Value::as_array_mut) {
                if members.len() != remaining[i] {
                    members.retain(|v| !dropped.contains(as_string(v).as_ref()));
                    if dropped.contains(as_string(&node["default"]).as_ref()) {
                        node.as_object_mut().unwrap().shift_remove("default");
                    }
                }
            }
            Some(node)
        })
        .collect();
    Feed {
        nodes,
        skipped,
        placeholders,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expired_detour_removes_dependents_and_repairs_group() {
        let result = convert(json!({"outbounds":[
          {"type":"selector","outbounds":["gone","safe","gone"],"default":"gone"},
          {"type":"vless","tag":"gone","detour":"empty"},
          {"type":"urltest","tag":"empty","outbounds":["down"]},
          {"server":"::","tag":"expired","remark":"down"},
          {"type":"socks","tag":"safe","server":"::1"}
        ]}));
        assert_eq!((result.placeholders, result.skipped), (1, 2));
        assert_eq!(
            result.nodes[0],
            json!({"type":"selector","outbounds":["safe"]})
        );
        assert_eq!(result.nodes.len(), 2);
    }
}
