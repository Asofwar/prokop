//! Parse the literal subset of UCI without evaluating shell syntax.
//! Repeated named sections merge, anonymous sections retain their order.
//! Keep an option and a one-item list distinct when comparing a reload.
use super::*;
use std::collections::HashMap;

#[derive(Default, Debug)]
pub(super) struct Section {
    pub name: Option<String>,
    pub kind: String,
    pub options: serde_json::Map<String, Value>,
}
impl PartialEq for Section {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.name == other.name
            && self.options.iter().eq(other.options.iter())
    }
}
fn statement(
    mut words: Vec<String>,
    items: &mut Vec<Section>,
    current: &mut Option<usize>,
    names: &mut HashMap<String, usize>,
) -> Option<()> {
    if words.is_empty() {
        return Some(());
    }
    if !(2..=3).contains(&words.len()) || words[1].is_empty() {
        return None;
    }
    let value = if words.len() == 3 {
        words.pop()?
    } else {
        String::new()
    };
    let key = words.pop()?;
    match words.pop()?.as_str() {
        "package" | "p" if value.is_empty() => (),
        "config" | "c" => {
            let name = (!value.is_empty()).then_some(value);
            if let Some(&index) = name.as_ref().and_then(|n| names.get(n)) {
                if items[index].kind != key {
                    return None;
                }
                *current = Some(index)
            } else {
                if let Some(n) = &name {
                    names.insert(n.clone(), items.len());
                }
                *current = Some(items.len());
                items.push(Section {
                    name,
                    kind: key,
                    ..Section::default()
                });
            }
        }
        mode @ ("option" | "o" | "list" | "l") => {
            let options = &mut items.get_mut((*current)?)?.options;
            if mode.starts_with('o') {
                if !value.is_empty() {
                    options.insert(key, value.into());
                }
            } else {
                let entry = options.entry(key).or_insert_with(|| json!([]));
                if !entry.is_array() {
                    let old = entry.take();
                    *entry = Value::Array(vec![old])
                }
                array(entry).push(value.into());
            }
        }
        _ => return None,
    }
    Some(())
}

pub(super) fn parse(data: &str) -> Option<Vec<Section>> {
    let mut rows = vec![];
    let mut names = HashMap::new();
    let mut current = None;
    let mut words = vec![];
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut comment = false;
    let mut chars = data.chars().peekable();
    while let Some(c) = chars.next() {
        if comment && c != '\n' {
            continue;
        }
        if Some(c) == quote {
            quote = None;
            continue;
        }
        if c == '\\' && quote != Some('\'') {
            if words.is_empty() {
                return None;
            }
            let next = chars.next()?;
            if next == '\n' || next == '\r' && chars.peek() == Some(&'\n') {
                return None;
            }
            word.get_or_insert_with(String::new).push(next)
        } else if quote.is_some() {
            word.as_mut()?.push(c)
        } else if matches!(c, '\'' | '"') {
            if words.is_empty() {
                return None;
            }
            word.get_or_insert_with(String::new);
            quote = Some(c)
        } else if c == ';' {
            return None;
        } else if c == '#' {
            comment = true
        } else if c.is_ascii_whitespace() || c == '\x0b' {
            if let Some(v) = word.take() {
                words.push(v)
            }
            if c == '\n' {
                comment = false;
                statement(
                    std::mem::take(&mut words),
                    &mut rows,
                    &mut current,
                    &mut names,
                )?
            }
        } else {
            word.get_or_insert_with(String::new).push(c)
        }
    }
    if quote.is_some() {
        return None;
    }
    if let Some(v) = word {
        words.push(v)
    }
    statement(words, &mut rows, &mut current, &mut names)?;
    Some(rows)
}
fn canonical(data: &str) -> Option<Vec<Section>> {
    let mut rows = parse(data)?;
    for row in &mut rows {
        row.options.shift_remove("shutdown_correctly");
    }
    Some(rows)
}
pub(super) fn holds(expected: &str) -> bool {
    let Some(data) = config() else { return false };
    if data == expected {
        return true;
    }
    let Some(rows) = canonical(&data) else {
        return false;
    };
    canonical(expected).is_some_and(|other| other == rows) && config().as_deref() == Some(&data)
}

fn settings(rows: &[Section]) -> Option<&serde_json::Map<String, Value>> {
    rows.iter()
        .find(|s| s.name.as_deref() == Some("settings"))
        .map(|s| &s.options)
}
fn schema(rows: &[Section]) -> Value {
    let s = settings(rows);
    let items = s.and_then(|v| v.get("applied_migrations"));
    let ids = match items {
        Some(Value::Array(_)) => items.map(strings).unwrap_or_default(),
        Some(v) => text(v).split_whitespace().map(String::from).collect(),
        None => vec![],
    };
    json!({"config_version":s.and_then(|v|v.get("config_version")).map(text).unwrap_or_default(),"applied_migrations":ids})
}
pub(super) fn metadata(data: &str) -> Value {
    // Inspect only schema declarations. Other options may use libuci
    // syntax that we deliberately never rewrite during a migration.
    let mut current = false;
    let mut version = String::new();
    let mut applied = Value::Null;
    for line in data.lines() {
        let mut fields = line.split_whitespace();
        let Some(kind) = fields.next() else { continue };
        if kind == "config" {
            current = fields
                .nth(1)
                .is_some_and(|v| v.trim_matches(['\'', '"']) == "settings");
            continue;
        }
        if !current || !matches!(kind, "option" | "list") {
            continue;
        }
        let Some(key @ ("config_version" | "applied_migrations")) = fields.next() else {
            continue;
        };
        let raw = line
            .trim_start()
            .trim_start_matches(kind)
            .trim_start()
            .trim_start_matches(key)
            .trim_start();
        let value = if let Some(c @ ('\'' | '"')) = raw.chars().next() {
            raw[1..].split(c).next().unwrap_or_default()
        } else {
            raw.split([' ', '\t', '#']).next().unwrap_or_default()
        };
        if key == "config_version" {
            version = value.into()
        } else if kind == "list" {
            if applied.is_string() {
                applied = Value::Array(vec![applied])
            }
            array(&mut applied).push(value.into());
        } else if !value.is_empty() {
            applied = value.into()
        }
    }
    let mut v = json!({"config_version":version,"applied_migrations":applied});
    v["applied_migrations"] = json!(v
        .list("applied_migrations")
        .into_iter()
        .filter(|id| !id.is_empty())
        .collect::<Vec<_>>());
    v
}
pub(super) fn behind(candidate: &Value, live: &Value) -> bool {
    let old = candidate.list("applied_migrations");
    if live
        .list("applied_migrations")
        .iter()
        .any(|id| migration::IDS.contains(&id.as_str()) && !old.contains(id))
    {
        return true;
    }
    let v = migration::version(&candidate.s("config_version"));
    v <= [1, 0, 4] && v < migration::version(&live.s("config_version"))
}
fn to_uci(rows: Vec<Section>) -> Vec<Value> {
    rows.into_iter()
        .enumerate()
        .map(|(i, row)| {
            let hash = row
                .kind
                .bytes()
                .fold(5381u32, |h, b| h.wrapping_mul(33).wrapping_add(b as u32));
            let anon = row.name.is_none();
            let name = row
                .name
                .unwrap_or_else(|| format!("cfg{:02x}{:04x}", i + 1, hash & 65535));
            let mut out = json!({".anonymous":anon,".type":row.kind,".name":name});
            for (key, value) in row.options {
                out[key] = value
            }
            out
        })
        .collect()
}
fn exported(
    rows: Vec<Value>,
    created: &std::collections::HashSet<String>,
) -> (Vec<Section>, String) {
    let mut data = String::new();
    let mut result = vec![];
    for row in rows {
        let name = row.s(".name");
        let mut section = Section {
            name: (!row.on(".anonymous") && !created.contains(&name)).then_some(name),
            kind: row.s(".type"),
            ..Section::default()
        };
        data.push_str(&format!("\nconfig {}", section.kind));
        if let Some(name) = &section.name {
            data.push(' ');
            data.push_str(&quoted(name))
        }
        data.push('\n');
        if let Value::Object(map) = row {
            for (k, v) in map {
                if k.starts_with('.')
                    || v.is_array() && values(&v).is_empty()
                    || !v.is_array() && text(&v).is_empty()
                {
                    continue;
                }
                if v.is_array() {
                    for item in values(&v) {
                        data.push_str(&format!("\tlist {k} {}\n", quoted(&text(item))))
                    }
                } else {
                    data.push_str(&format!("\toption {k} {}\n", quoted(&text(&v))))
                }
                section.options.insert(k, v);
            }
        }
        result.push(section)
    }
    data.push('\n');
    (result, data)
}

pub(super) struct Candidate {
    pub content: String,
    pub migration: Value,
    pub notices: Vec<Value>,
}
pub(super) fn prepare(
    router: &Router,
    target: &Value,
    before: &str,
) -> std::result::Result<Candidate, Value> {
    let from = version_of(target);
    let versions = || json!({"from":from,"to":current_version()});
    let fail = |detail: &str| json!({"status":"failed","reason":"snapshot_migration_failed","detail":detail,"migration":versions()});
    let original = Candidate {
        content: target.s("content"),
        migration: Value::Null,
        notices: Vec::new(),
    };
    let quick = metadata(before);
    if (!quick.items("applied_migrations").is_empty() || !quick.s("config_version").is_empty())
        && !behind(&metadata(&original.content), &quick)
    {
        return Ok(original);
    }
    let active = parse(before);
    let live = active
        .as_ref()
        .map(|r| schema(r))
        .unwrap_or_else(|| json!({"config_version":"","applied_migrations":migration::IDS}));
    if live.items("applied_migrations").is_empty() && live.s("config_version").is_empty() {
        return Ok(original);
    }
    let rows = parse(&original.content).ok_or_else(|| fail("unreadable"))?;
    let old = schema(&rows);
    if !behind(&old, &live) {
        return Ok(original);
    }
    if settings(&rows).is_none() {
        return Err(fail("no_settings"));
    }
    let secret = active
        .as_deref()
        .and_then(settings)
        .and_then(|s| s.get("yacd_secret_key"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let mut model = migration::Model::with_rows(router, to_uci(rows), true)
        .map_err(|_| fail("migration_error"))?;
    if !secret.is_empty()
        && model.s(0, "yacd_secret_key").trim().is_empty()
        && !model
            .words(0, "applied_migrations")
            .iter()
            .any(|s| s == "clash_api_secret_v1")
    {
        model.rows[0]["yacd_secret_key"] = secret.into()
    }
    model.apply("prokop");
    let notices = std::mem::take(&mut model.notices);
    let created = std::mem::take(&mut model.created);
    let (expected, content) = exported(model.ordered(), &created);
    if content.len() > MAX || parse(&content).as_ref() != Some(&expected) {
        return Err(fail("export_failed"));
    }
    let result = schema(&expected);
    if behind(&result, &live) {
        return Err(fail("incomplete"));
    }
    let mut migration = versions();
    migration["migrations"] = json!(result
        .items("applied_migrations")
        .iter()
        .filter(|id| !old.items("applied_migrations").contains(id))
        .collect::<Vec<_>>());
    Ok(Candidate {
        content,
        migration,
        notices,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parser_preserves_order_comments_lists_and_literal_escapes() {
        let raw="config section 'one'\noption a 'abc'\\''xyz' # trailing comment\nlist a 'foo\nbar'\nconfig section 'one'\noption b 'z'";
        let rows = parse(raw).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].options["a"], json!(["abc'xyz", "foo\nbar"]));
        assert!(parse("config section 'broken\n").is_none());
        assert!(parse("config section x; config section y").is_none());
    }
}
