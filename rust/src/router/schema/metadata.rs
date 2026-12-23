//! One reader for section caches, single-object metadata and old positional
//! arrays. Preserve the original keys when presenting historical records.
use super::*;

pub(in crate::router) fn extra(v: &Value) -> bool {
    v.as_object().is_some_and(|o| o.len() > 1)
}

pub(in crate::router) fn items(value: Value) -> Vec<Value> {
    match value {
        Value::Array(mut items) => {
            items.retain(extra);
            items
        }
        item if extra(&item) => vec![item],
        _ => vec![],
    }
}

fn marker(v: &Value) -> (String, Option<usize>) {
    let section = if !v["sourceSection"].is_null() {
        "sourceSection"
    } else {
        "source_section"
    };
    let index = if !v["sourceIndex"].is_null() {
        "sourceIndex"
    } else {
        "source_index"
    };
    (v.s(section), v.s(index).parse().ok())
}

pub(in crate::router) fn attach(mut item: Value, index: usize, source: &str) -> Option<Value> {
    if !extra(&item) {
        return None;
    }
    item["sourceIndex"] = index.into();
    item["sourceSection"] = source.into();
    // Old clients may still consume these keys after a source was reordered.
    if item.get("source_index").is_some() {
        item["source_index"] = index.into();
    }
    if item.get("source_section").is_some() {
        item["source_section"] = source.into();
    }
    Some(item)
}

fn marked(items: &[Value]) -> bool {
    items.iter().any(|v| {
        let (id, index) = marker(v);
        !id.is_empty() || index.is_some()
    })
}
fn matches(item: &Value, index: usize, id: &str) -> bool {
    let (name, n) = marker(item);
    if name.is_empty() {
        n == Some(index)
    } else {
        name == id
    }
}

// A section id wins over an index. Use position only for an entirely
// unmarked document, never for unmarked rows mixed into a modern cache.
pub(in crate::router) fn select(items: &mut Vec<Value>, index: usize, id: &str, keep: bool) {
    let identified = marked(items);
    let mut position = 0;
    items.retain(|item| {
        position += 1;
        let selected = if identified {
            matches(item, index, id)
        } else {
            position == index
        };
        selected == keep
    });
}
pub(in crate::router) fn order(v: &Value) -> usize {
    marker(v).1.filter(|n| *n > 0).unwrap_or(999999)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn section_over_index_and_legacy_positions() {
        let mut records = items(json!([{"source_index":2,"source_section":"a","used":1},
         {"sourceIndex":2,"sourceSection":"b","used":2},{"source_index":2,"used":3},{"name":"n","used":4}]));
        select(&mut records, 2, "b", true);
        assert_eq!(
            records
                .iter()
                .map(|r| r["used"].clone())
                .collect::<Vec<_>>(),
            vec![json!(2), json!(3)]
        );
        let mut old = items(json!([{"name":"a","used":1},{"name":"b","used":2}]));
        select(&mut old, 1, "absent", false);
        assert_eq!(
            old,
            json!([{"name":"b","used":2}]).as_array().unwrap().clone()
        );
        let moved = attach(json!({"source_index":9,"source_section":"old"}), 1, "new").unwrap();
        assert_eq!(moved["source_index"], moved["sourceIndex"]);
        assert_eq!(moved["source_section"], moved["sourceSection"]);
    }
}
