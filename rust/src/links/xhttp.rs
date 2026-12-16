use super::{nonempty, num, text, yes, Link, WS};
use serde_json::{json, Value};

fn object(v: &Value) -> Value {
    if let Some(s) = v.as_str() {
        return serde_json::from_str(s).unwrap_or(Value::Null);
    }
    v.clone()
}

pub(crate) fn present(value: &Value) -> bool {
    !value.is_null() && value != ""
}

fn extra_settings(value: &Value) -> Value {
    let extra = object(value);
    let xhttp = object(&extra["xhttpSettings"]);
    let download = object(&object(&extra["downloadSettings"])["xhttpSettings"]);
    let mut merged = json!({});
    for source in [
        &extra,
        &xhttp,
        &object(&xhttp["extra"]),
        &download,
        &object(&download["extra"]),
    ] {
        if let Some(fields) = source.as_object() {
            for (key, value) in fields {
                if present(value) {
                    merged[key] = value.clone();
                }
            }
        }
    }
    merged
}

fn setting<'a>(sources: &[&'a Value], key: &str, aliases: &[&str]) -> &'a Value {
    for source in sources {
        for name in aliases.iter().copied().chain(std::iter::once(key)) {
            if present(&source[name]) {
                return &source[name];
            }
        }
    }
    &Value::Null
}

fn integer(v: &Value, positive: bool) -> Option<u64> {
    let n = if let Some(number) = v.as_f64() {
        if number < 0.0 || number.fract() != 0.0 {
            return None;
        }
        number as u64
    } else {
        num(v.as_str()?.trim_matches(WS))?
    };
    (!positive || n > 0).then_some(n)
}

pub(crate) fn range(value: &Value, positive: bool) -> Option<Value> {
    if value.is_object() {
        let from = integer(&value["from"], positive)?;
        let to = integer(&value["to"], positive)?;
        return (from <= to).then(|| json!({"from":from,"to":to}));
    }
    if let Some(number) = integer(value, positive) {
        return Some(number.into());
    }
    let (a, b) = value.as_str()?.split_once('-')?;
    let from = num(a.trim_matches(WS))?;
    let to = num(b.trim_matches(WS))?;
    (from <= to && (!positive || from > 0)).then(|| format!("{from}-{to}").into())
}

fn xmux(value: &Value) -> Option<Value> {
    let obj = object(value);
    let mut result = json!({});
    for (field, camel) in [
        ("max_concurrency", "maxConcurrency"),
        ("max_connections", "maxConnections"),
        ("c_max_reuse_times", "cMaxReuseTimes"),
        ("h_max_request_times", "hMaxRequestTimes"),
        ("h_max_reusable_secs", "hMaxReusableSecs"),
        ("h_keep_alive_period", "hKeepAlivePeriod"),
    ] {
        let value = setting(&[&obj], field, &[camel]);
        let normalized = if field == "h_keep_alive_period" {
            integer(value, false).map(Value::from)
        } else {
            range(value, false)
        };
        if let Some(v) = normalized {
            result[field] = v;
        }
    }
    result
        .as_object()
        .is_some_and(|m| !m.is_empty())
        .then_some(result)
}

const EXTENDED: &[(&str, &str, &[&str])] = &[
    (
        "uplink_http_method",
        "method",
        &["uplinkHTTPMethod", "uplinkHttpMethod"],
    ),
    ("session_placement", "placement", &["sessionPlacement"]),
    ("session_key", "key", &["sessionKey"]),
    ("seq_placement", "placement", &["seqPlacement"]),
    ("seq_key", "key", &["seqKey"]),
    ("uplink_data_placement", "data", &["uplinkDataPlacement"]),
    ("uplink_data_key", "key", &["uplinkDataKey"]),
    ("uplink_chunk_size", "range", &["uplinkChunkSize"]),
    ("x_padding_obfs_mode", "bool", &["xPaddingObfsMode"]),
    ("x_padding_key", "key", &["xPaddingKey"]),
    ("x_padding_header", "key", &["xPaddingHeader"]),
    ("x_padding_placement", "padding", &["xPaddingPlacement"]),
    ("x_padding_method", "padding_method", &["xPaddingMethod"]),
    ("sc_max_buffered_posts", "count", &["scMaxBufferedPosts"]),
    ("no_sse_header", "bool", &["noSSEHeader", "noSseHeader"]),
    (
        "session_id_table",
        "table",
        &["sessionIDTable", "sessionIdTable"],
    ),
    (
        "session_id_length",
        "range",
        &["sessionIDLength", "sessionIdLength"],
    ),
];

fn extended(kind: &str, value: &Value, mode: &str) -> Option<Value> {
    let s = text(value);
    let t = s.trim_matches(WS);
    let allowed = match kind {
        "bool" => return Some(yes(&s).into()),
        "range" => return range(value, true),
        "count" => return integer(value, true).map(Value::from),
        "key" => {
            (1..=64).contains(&t.len())
                && t.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        }
        "table" => (1..=256).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_graphic()),
        "method" => {
            let method = t.to_ascii_uppercase();
            return ((1..=16).contains(&method.len())
                && method.bytes().all(|b| b.is_ascii_uppercase())
                && (method != "GET" || mode == "packet-up"))
                .then(|| method.into());
        }
        "placement" => matches!(t, "path" | "cookie" | "header" | "query"),
        "padding" => matches!(t, "cookie" | "header" | "query" | "queryInHeader"),
        "padding_method" => matches!(t, "repeat-x" | "tokenish"),
        "data" => {
            matches!(t, "auto" | "body") || mode == "packet-up" && matches!(t, "cookie" | "header")
        }
        _ => false,
    };
    allowed.then(|| t.into())
}

pub(super) fn transport(url: &Link<'_>) -> Value {
    build(&url.query, Some(url.first(&["host", "sni"])))
}

pub(crate) fn from_settings(settings: &Value) -> Value {
    build(settings, None)
}

fn build(query: &Value, uri_host: Option<&str>) -> Value {
    let mode = match query["mode"].as_str().unwrap_or("") {
        m @ ("packet-up" | "stream-up" | "stream-one") => m,
        _ => "auto",
    };
    let path = query["path"].as_str().and_then(nonempty).unwrap_or("/");
    let mut out = json!({"type":"xhttp","mode":mode,"path":path,"x_padding_bytes":"100-1000",
        "no_grpc_header":false,"sc_max_each_post_bytes":1000000,"sc_min_posts_interval_ms":30});
    if let Some(host) = nonempty(uri_host.unwrap_or_else(|| query["host"].as_str().unwrap_or(""))) {
        out["host"] = host.into();
    }
    let extra = extra_settings(&query["extra"]);
    let sources = [query, &extra];
    // In Xray JSON the base fields and xmux live directly in xhttpSettings.
    let base = if uri_host.is_some() {
        &sources[..]
    } else {
        &sources[..1]
    };
    for (key, alias, positive) in [
        ("x_padding_bytes", "xPaddingBytes", true),
        ("sc_max_each_post_bytes", "scMaxEachPostBytes", true),
        ("sc_min_posts_interval_ms", "scMinPostsIntervalMs", false),
        ("sc_stream_up_server_secs", "scStreamUpServerSecs", false),
    ] {
        if let Some(v) = range(setting(base, key, &[alias]), positive) {
            out[key] = v;
        }
    }
    let no_grpc = setting(base, "no_grpc_header", &["noGRPCHeader"]);
    if present(no_grpc) {
        out["no_grpc_header"] = yes(&text(no_grpc)).into();
    }
    for &(key, kind, aliases) in EXTENDED {
        let val = setting(&sources, key, aliases);
        if present(val) {
            if let Some(v) = extended(kind, val, mode) {
                out[key] = v;
            }
        }
    }
    if let Some(settings) = xmux(setting(base, "xmux", &[])) {
        out["xmux"] = settings;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn value_priority_and_bounds() {
        let url=Link::new("vless://a@host:443?type=xhttp&xPaddingBytes=8-14&extra=%7B%22xPaddingBytes%22%3A1%7D&sessionIDTable=a+b&uplinkHTTPMethod=get").unwrap();
        let t = transport(&url);
        assert_eq!(t["x_padding_bytes"], "8-14");
        assert!(t["session_id_table"].is_null());
        assert!(t["uplink_http_method"].is_null());
        assert_eq!(range(&json!({"from":0,"to":1}), true), None);
        assert_eq!(
            xmux(&json!({"maxConnections":"0-4"})),
            Some(json!({"max_connections":"0-4"}))
        );
    }
}
