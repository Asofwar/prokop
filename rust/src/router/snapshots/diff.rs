use super::*;
use std::collections::HashMap;

fn safe(key: &str, raw: &str) -> String {
    if matches!(key, "dns_server" | "bootstrap_dns_server")
        && raw.parse::<std::net::IpAddr>().is_ok()
    {
        return raw.into();
    }
    let key = key.to_ascii_lowercase();
    let secret = [
        "pass",
        "secret",
        "token",
        "auth",
        "uuid",
        "key",
        "private",
        "credential",
        "cookie",
        "psk",
        "cert",
        "hwid",
        "chat_id",
        "user",
        "proxy_string",
        "url",
        "link",
        "json",
    ];
    if !key.ends_with("_enabled") && secret.iter().any(|s| key.contains(s)) {
        return "***".into();
    }
    if raw.len() <= 32
        && raw
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && raw
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_-".contains(&c))
    {
        return raw.into();
    }
    "***".into()
}
fn view(key: &str, entry: &Value) -> Value {
    match entry {
        Value::Null => Value::Null,
        Value::Array(items) => {
            Value::Array(items.iter().map(|v| safe(key, &text(v)).into()).collect())
        }
        _ => safe(key, &text(entry)).into(),
    }
}
fn options(data: &str) -> Value {
    let mut counts = HashMap::new();
    let mut result = json!({});
    let rows = schema::parse(&data.replace("\r\n", "\n")).unwrap_or_default();
    for s in rows {
        let n = counts.entry(s.kind.clone()).or_insert(0);
        let id = s.name.unwrap_or_else(|| format!("@{}[{n}]", s.kind));
        *n += 1;
        for (k, v) in s.options {
            result[format!("{id}.{k}")] = v
        }
    }
    result
}
pub(in crate::router) fn changes(before: &str, after: &str) -> Value {
    let old = options(before);
    let new = options(after);
    let keys = |v: &Value| {
        v.as_object()
            .into_iter()
            .flat_map(|o| o.keys())
            .cloned()
            .collect::<Vec<_>>()
    };
    let mut result = vec![];
    let mut total = 0;
    for path in keys(&old)
        .into_iter()
        .chain(keys(&new).into_iter().filter(|k| old.get(k).is_none()))
    {
        let a = &old[&path];
        let b = &new[&path];
        if a == b {
            continue;
        }
        total += 1;
        if total > 100 {
            continue;
        }
        let Some((section, option)) = path.rsplit_once('.') else {
            continue;
        };
        let mut row = json!({"section":section,"option":option});
        if a.is_array() || b.is_array() {
            row["kind"] = "list".into()
        }
        row["before"] = view(option, a);
        row["after"] = view(option, b);
        result.push(row)
    }
    if total > 100 {
        result.push(json!({"truncated":true,"total":total}))
    }
    Value::Array(result)
}
