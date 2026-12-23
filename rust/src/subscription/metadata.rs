//! Provider metadata. HTTP headers override the body preamble. Raw names
//! retain their first position and their last non-empty value.
use crate::{
    as_string,
    links::{b64, decode, nonempty, WS},
    Error,
};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::fs;

fn allowed(key: &str) -> bool {
    matches!(
        key,
        "profile-title"
            | "subscription-userinfo"
            | "profile-web-page-url"
            | "support-url"
            | "announce"
            | "announce-url"
            | "subscription-refill-date"
            | "content-disposition"
    )
}

fn comment(line: &str) -> Option<&str> {
    line.strip_prefix('#').or_else(|| line.strip_prefix("//"))
}

pub(super) fn preamble(line: &str) -> bool {
    comment(line)
        .and_then(|s| s.split_once(':'))
        .is_some_and(|(key, _)| allowed(&key.trim_matches([' ', '\t']).to_ascii_lowercase()))
}

fn collect(data: &str, headers: bool) -> Value {
    let mut result = json!({});
    for line in data.lines().take(if headers { usize::MAX } else { 20 }) {
        let line = line.trim_matches(WS);
        let Some(text) = (if headers { Some(line) } else { comment(line) }) else {
            continue;
        };
        if let Some((key, value)) = text.split_once(':') {
            let key = key.trim_matches(WS).to_ascii_lowercase();
            let value = value.trim_matches(WS).replace('\r', "");
            if allowed(&key) && !value.is_empty() {
                result[key] = value.into();
            }
        }
    }
    result
}

fn clean(value: &str, max: usize, decode64: bool) -> Option<String> {
    let decoded;
    let s = if decode64
        && value
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("base64:"))
    {
        decoded = String::from_utf8(b64(&value[7..])?).ok()?;
        &decoded
    } else {
        value
    };
    let mut text = String::new();
    let mut space = false;
    for c in s.chars() {
        if c.is_ascii_control() || matches!(c, ' ' | '<' | '>') {
            space = !text.is_empty();
        } else {
            if space {
                text.push(' ');
                space = false;
            }
            if text.len() + c.len_utf8() > max {
                break;
            }
            text.push(c);
        }
    }
    (!text.is_empty()).then_some(text)
}

fn clean_url(value: &str) -> Option<&str> {
    let s = value.trim_matches(WS);
    (s.len() <= 2048
        && (s.starts_with("http://") || s.starts_with("https://"))
        && !s.bytes().any(|c| c <= 32 || c == 127))
    .then_some(s)
}

fn filename(value: &str) -> Option<String> {
    let name = if let Some((_, s)) = value.split_once("filename=\"") {
        s.split('"').next()?
    } else {
        value
            .split_once("filename=")?
            .1
            .split(';')
            .next()?
            .trim_end_matches('"')
    };
    clean(name, 120, false).map(|s| s.replace(['/', '\\'], "_"))
}

fn count(s: &str) -> Result<Option<u64>, Error> {
    let s = s.trim_matches(WS);
    if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) {
        return Ok(None);
    }
    s.parse::<i64>()
        .map(|n| Some(n as u64))
        .map_err(|_| Error::Unsupported)
}

fn ui(raw: &Value) -> Result<Value, Error> {
    let field = |key: &str| raw[key].as_str().unwrap_or("");
    let mut result = json!({"version":1});
    if let Some(s) = clean(field("profile-title"), 120, true) {
        result["title"] = s.into();
    }
    let (mut upload, mut download, mut total, mut expire) = (None, None, None, None);
    for part in field("subscription-userinfo").split(';') {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        let dst = match key.trim_matches(WS).to_ascii_lowercase().as_str() {
            "upload" => &mut upload,
            "download" => &mut download,
            "total" => &mut total,
            "expire" => &mut expire,
            _ => continue,
        };
        if let Some(n) = count(value)? {
            *dst = Some(n);
        }
    }
    if upload.or(download).or(total).or(expire).is_some() {
        let used = upload.unwrap_or_default() + download.unwrap_or_default();
        let mut traffic = json!({"used":used,"isUnlimited":total.unwrap_or_default()==0});
        if let Some(n) = upload {
            traffic["upload"] = n.into();
        }
        if let Some(n) = download {
            traffic["download"] = n.into();
        }
        if let Some(n) = total.filter(|&n| n > 0) {
            traffic["total"] = n.into();
            traffic["remaining"] = n.saturating_sub(used).into();
        }
        result["traffic"] = traffic;
    }
    if let Some(n) = expire.filter(|&n| n > 0) {
        result["expire"] = n.into();
    }
    if let Some(n) = count(&as_string(&raw["subscription-refill-date"]))?.filter(|&n| n > 0) {
        result["refillDate"] = n.into();
    }
    if let Some(s) = clean_url(field("profile-web-page-url")) {
        result["webPageUrl"] = s.into();
    }
    if let Some(s) = clean_url(field("support-url")) {
        result["supportUrl"] = s.into();
    }
    if let Some(s) = clean(field("announce"), 500, true) {
        result["announce"] = s.into();
    }
    if let Some(s) = clean_url(field("announce-url")) {
        result["announceUrl"] = s.into();
    }
    if let Some(s) = filename(field("content-disposition")) {
        result["fileName"] = s.into();
    }
    let description = raw["meta"]["serverDescription"]
        .as_str()
        .and_then(nonempty)
        .unwrap_or_else(|| field("server-description"));
    if let Some(s) = clean(description, 160, false) {
        result["serverDescription"] = s.into();
    }
    Ok(result)
}

pub(super) fn extract(headers: &str, data: &str) -> Result<Value, Error> {
    let mut raw = collect(data, false);
    if raw.as_object().is_some_and(|o| o.is_empty()) && !data.contains("://") {
        if let Some(decoded) = b64(data).and_then(|bytes| String::from_utf8(bytes).ok()) {
            raw = collect(&decoded, false);
        }
    }
    if let Value::Object(headers) = collect(headers, true) {
        for (key, value) in headers {
            raw[key] = value;
        }
    }
    if data.trim_start_matches(WS).starts_with('{') {
        let mut body: Value = serde_json::from_str(data).map_err(|_| Error::Unsupported)?;
        if body["meta"].is_object() {
            raw["meta"] = body["meta"].take();
        }
    }
    ui(&raw)
}

pub(crate) fn read(mode: &str, files: &[OsString]) -> Result<Value, Error> {
    let value = match (mode, files) {
        ("headers" | "body", [path]) => collect(&fs::read_to_string(path)?, mode == "headers"),
        ("ui", [path]) => ui(&crate::read_json(path)?)?,
        ("extract", [headers, body]) => {
            extract(&fs::read_to_string(headers)?, &fs::read_to_string(body)?)?
        }
        _ => return Err(Error::Usage),
    };
    Ok(json!({"version":1,"kind":"metadata","mode":mode,"value":value}))
}

pub(crate) fn warning(feed: &Value) -> Result<Value, Error> {
    let skipped = count(&as_string(&feed["skipped"]))?.unwrap_or_default();
    let placeholders = count(&as_string(&feed["placeholders"]))?.unwrap_or_default();
    let mut messages = Vec::new();
    if skipped != 0 {
        let kind = if feed["format"] == "clash-yaml" {
            "Clash proxy entries"
        } else {
            "subscription links"
        };
        messages.push(format!("Skipped {skipped} invalid or unsupported {kind}"));
    }
    if placeholders != 0 {
        messages.push(format!("Skipped {placeholders} placeholder entries with address 0.0.0.0 or :: (the provider's notices, such as an expired subscription)"));
    }
    Ok(json!({"version":1,"kind":"warning","message":messages.join("; ")}))
}

pub(crate) fn fragment(raw: &str) -> Value {
    let s = raw.split_once('#').map_or("", |(_, s)| s);
    let line = if s.contains(['+', '%']) {
        decode(s, true)
    } else {
        format!("{s}\n")
    };
    json!({"version":1,"kind":"fragment","text":line})
}

pub(crate) fn source(raw: &str) -> Value {
    let s = raw.trim_matches(WS);
    let (scheme, rest) = s.split_once("://").unwrap_or_default();
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit('@')
        .next()
        .unwrap_or_default();
    let host = if let Some(ip) = authority.strip_prefix('[') {
        ip.split_once(']').map_or(authority, |(ip, _)| ip)
    } else if authority.matches(':').count() == 1 {
        authority.split(':').next().unwrap_or_default()
    } else {
        authority
    };
    let error = if s.is_empty() {
        "Subscription URL cannot be empty"
    } else if s.contains('|') {
        "Configure User-Agent in the subscription item settings"
    } else if !scheme.eq_ignore_ascii_case("https") {
        "Subscription URL must use HTTPS"
    } else if s.contains(WS) || host.is_empty() {
        "Invalid URL format"
    } else {
        ""
    };
    let url = if error.is_empty() { s } else { "" };
    json!({"version":1,"kind":"source","entry":{"valid":error.is_empty(),"url":url,"user_agent":"","error":error}})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_fields_are_limited_and_headers_win() {
        let value=extract("profile-title: <b>Top</b>\nsubscription-userinfo: upload=6; download=4; total=8\nsupport-url: file://bad",
            "# profile-title: other\n// announce: base64:SGVsbG8=\n").unwrap();
        assert_eq!(
            value,
            json!({"version":1,"title":"b Top /b",
            "traffic":{"used":10,"isUnlimited":false,"upload":6,"download":4,"total":8,"remaining":0},"announce":"Hello"})
        );
        assert_eq!(clean("🌍🌌", 5, false), Some("🌍".into()));
        assert_eq!(
            collect(&format!("{}# profile-title: late", "\n".repeat(20)), false),
            json!({})
        );
    }
}
