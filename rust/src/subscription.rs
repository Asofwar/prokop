mod clash;
pub(crate) mod content;
pub(crate) mod metadata;
mod singbox;
mod xray;
mod yaml;
use super::Error;
use serde_json::Value;

pub(super) fn valid(feed: &Value) -> bool {
    let Some(nodes) = feed["outbounds"].as_array() else {
        return false;
    };
    !nodes.is_empty() && nodes.iter().all(valid_node)
}

fn valid_node(node: &Value) -> bool {
    let reality = &node["tls"]["reality"];
    !reality.is_object()
        || reality["enabled"] == false
        || reality["public_key"].as_str().is_some_and(|key| {
            key.len() == 43
                && key
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        })
}

fn strip_metadata(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(strip_metadata),
        Value::Object(fields) => {
            fields.remove("share_link");
            fields.remove("__prokop_filter_names");
            fields.sort_keys();
            fields.values_mut().for_each(strip_metadata);
        }
        _ => (),
    }
}

fn runtime_key(mut node: Value, ignore_names: bool) -> Vec<u8> {
    if ignore_names {
        if let Some(obj) = node.as_object_mut() {
            obj.remove("tag");
        }
    }
    strip_metadata(&mut node);
    crate::json_text(&node).into_bytes()
}

// A multiset of exact records. Only object keys and the outer list are sorted.
pub(super) fn signature(mut feed: Value, ignore_names: bool) -> Result<Vec<Vec<u8>>, Error> {
    let Some(Value::Array(nodes)) = feed.as_object_mut().and_then(|m| m.remove("outbounds")) else {
        return Err(Error::Unsupported);
    };
    let mut result: Vec<_> = nodes
        .into_iter()
        .map(|node| runtime_key(node, ignore_names))
        .collect();
    result.sort_unstable();
    Ok(result)
}

const ALIASES: &str = "__prokop_filter_names";

// Alias matching is deliberately stricter than ignoring the server tag
// during refresh. Nested fields, endpoint, transport and credentials count.
fn connection(mut node: Value) -> Option<Vec<u8>> {
    if !node["server"].as_str().is_some_and(|s| !s.is_empty())
        || matches!(node["type"].as_str(), Some("selector" | "urltest"))
    {
        return None;
    }
    node.as_object_mut()?.retain(|key, _| {
        !matches!(key.as_str(), "tag" | "remark" | "share_link") && !key.starts_with("__prokop_")
    });
    node.sort_all_objects();
    Some(crate::json_text(&node).into_bytes())
}

type History = std::collections::HashMap<Vec<u8>, Vec<String>>;
fn remember(history: &mut History, old: &Value) {
    let Some(key) = connection(old.clone()) else {
        return;
    };
    let names = history.entry(key).or_default();
    let metadata = old[ALIASES].as_array().into_iter().flatten();
    for value in [&old["remark"], &old["tag"]].into_iter().chain(metadata) {
        if let Some(name) = value.as_str().filter(|s| !s.is_empty()) {
            if !names.iter().any(|s| s == name) {
                names.push(name.to_owned());
            }
        }
    }
}

fn inherit(history: &History, node: &mut Value) {
    if let Some(obj) = node.as_object_mut() {
        obj.shift_remove(ALIASES);
    }
    if history.is_empty() {
        return;
    }
    if let Some(names) = connection(node.clone())
        .and_then(|key| history.get(&key))
        .filter(|names| !names.is_empty())
    {
        node[ALIASES] = Value::from(names.clone());
    }
}

pub(super) fn aliases(previous: Value, mut next: Value) -> Result<Value, Error> {
    let mut history = History::new();
    for old in previous["outbounds"].as_array().into_iter().flatten() {
        remember(&mut history, old);
    }
    drop(previous);
    let nodes = next
        .get_mut("outbounds")
        .and_then(Value::as_array_mut)
        .ok_or(Error::Unsupported)?;
    let count = nodes.len();
    for node in nodes {
        inherit(&history, node);
    }
    let mut response = serde_json::json!({"version":1,"kind":"aliases","count":count});
    response["feed"] = next;
    Ok(response)
}

// A refresh indexes the previous cache once. Consume one occurrence per
// new node, so duplicates count and a reordering cannot trigger a reload.
struct Refresh {
    history: History,
    remaining: Option<std::collections::HashMap<Vec<u8>, usize>>,
    scheduled: bool,
}

impl Refresh {
    fn new(mut previous: Value, scheduled: bool) -> Self {
        let mut history = History::new();
        let mut remaining = std::collections::HashMap::new();
        if let Some(Value::Array(nodes)) =
            previous.as_object_mut().and_then(|o| o.remove("outbounds"))
        {
            for node in nodes {
                remember(&mut history, &node);
                *remaining.entry(runtime_key(node, scheduled)).or_insert(0) += 1;
            }
        }
        Self {
            history,
            remaining: (!remaining.is_empty()).then_some(remaining),
            scheduled,
        }
    }

    fn prepare(&mut self, node: &mut Value) {
        crate::links::share::fill(node);
        inherit(&self.history, node);
        let Some(remaining) = self.remaining.as_mut() else {
            return;
        };
        let key = runtime_key(node.clone(), self.scheduled);
        if let Some(count) = remaining.get_mut(&key) {
            *count -= 1;
            if *count == 0 {
                remaining.remove(&key);
            }
        } else {
            self.remaining = None;
        }
    }

    fn unchanged(&self) -> bool {
        self.remaining.as_ref().is_some_and(|r| r.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_follow_ucode_runtime_precision() {
        for (v, expected) in [
            (0.1, "0.1"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (1.2345678901234567, "1.2345678901235"),
            (0.00001234, "1.234e-05"),
            (1e14, "1e+14"),
            (1e13, "10000000000000.0"),
        ] {
            assert_eq!(crate::json_text(&json!(v)), expected);
        }
    }

    #[test]
    fn nested_names_and_list_order_still_matter() {
        let sign =
            |name, nested, members| {
                signature(json!({"outbounds":[
            {"tag":name, "config":{"tag":nested, "share_link":name}, "outbounds":members}
        ]}), true).unwrap()
            };
        let a = sign("a", "b", ["1", "2"]);
        assert_eq!(a, sign("renamed", "b", ["1", "2"]));
        assert_ne!(a, sign("a", "changed", ["1", "2"]));
        assert_ne!(a, sign("a", "b", ["2", "1"]));
    }

    #[test]
    fn missing_outbounds_are_not_two_matching_empty_lists() {
        assert!(signature(json!({}), false).is_err());
        assert!(!valid(&json!({"outbounds":[]})));
        assert!(!valid(
            &json!({"outbounds":[{"tls":{"reality":{"enabled":0}}}]})
        ));
        assert!(valid(
            &json!({"outbounds":[{"tls":{"reality":{"enabled":false}}}]})
        ));
    }
}
