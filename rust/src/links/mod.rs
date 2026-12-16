//! URI-list normalization. Each invocation handles the entire input.
pub(crate) mod protocols;
pub(crate) mod share;
pub(crate) mod tls;
pub(crate) mod xhttp;

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};

pub(crate) const WS: [char; 4] = [' ', '\n', '\t', '\r'];

pub(crate) fn nonempty(s: &str) -> Option<&str> {
    (!s.is_empty()).then_some(s)
}

fn split(s: &str, delimiter: char) -> (&str, &str) {
    s.split_once(delimiter).unwrap_or((s, ""))
}

pub(crate) fn num(s: &str) -> Option<u64> {
    if !s.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

pub(crate) fn port(s: &str) -> Option<u16> {
    let n = num(s)?;
    (n > 0).then_some(())?;
    n.try_into().ok()
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        _ => v.to_string(),
    }
}

pub(crate) fn yes(s: &str) -> bool {
    matches!(s.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

pub(crate) fn csv(s: &str) -> Vec<&str> {
    s.split(',').filter(|s| !s.is_empty()).collect()
}

pub(crate) fn b64(s: &str) -> Option<Vec<u8>> {
    let mut data: Vec<_> = s
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .map(|b| match b {
            b'-' => b'+',
            b'_' => b'/',
            _ => b,
        })
        .collect();
    if data.is_empty() || data.len() % 4 == 1 {
        return None;
    }
    while data.len() % 4 != 0 {
        data.push(b'=');
    }
    STANDARD.decode(data).ok()
}

pub(crate) fn decode(s: &str, plus: bool) -> String {
    let mut bytes = Vec::with_capacity(s.len());
    let mut it = s.bytes();
    while let Some(b) = it.next() {
        if b == b'%' {
            let mut pair = it.clone();
            let hex = |b: u8| (b as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (pair.next().and_then(hex), pair.next().and_then(hex)) {
                bytes.push((hi * 16 + lo) as u8);
                it = pair;
                continue;
            }
        }
        bytes.push(if plus && b == b'+' { b' ' } else { b });
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn query(s: &str) -> Value {
    let mut params = json!({});
    for entry in s.split('&') {
        let (key, val) = split(entry, '=');
        if !key.is_empty() {
            params[decode(key, true)] = decode(val, true).into();
        }
    }
    params
}

fn authority(s: &str) -> Option<(&str, &str)> {
    let s = s.strip_suffix('/').unwrap_or(s);
    if let Some(v) = s.strip_prefix('[') {
        let (host, number) = v.split_once("]:")?;
        return Some((nonempty(host)?, nonempty(number)?));
    }
    let (host, number) = s.rsplit_once(':')?;
    Some((nonempty(host)?, number))
}

pub(crate) fn placeholder(host: &str) -> bool {
    let host = host.trim_matches(WS).to_ascii_lowercase();
    let s = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&host);
    if s.contains(':') {
        let s = s.strip_prefix("::ffff:").unwrap_or(s);
        return !s.is_empty() && s.bytes().all(|c| matches!(c, b'0' | b':' | b'.'));
    }
    s.split('.').count() <= 4
        && s.split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|c| c == b'0'))
}

struct Link<'a> {
    raw: &'a str,
    scheme: String,
    auth: &'a str,
    host: &'a str,
    port: &'a str,
    fragment: String,
    query: Value,
}

impl<'a> Link<'a> {
    fn new(raw: &'a str) -> Option<Self> {
        let (scheme, rest) = raw.split_once("://")?;
        let (rest, fragment) = split(rest, '#');
        let (rest, params) = split(rest, '?');
        let hostpart = split(rest, '/').0;
        let (auth, server) = hostpart.rsplit_once('@').unwrap_or(("", hostpart));
        let (host, port) = authority(server)?;
        Some(Self {
            raw,
            scheme: nonempty(scheme)?.to_ascii_lowercase(),
            auth,
            host,
            port,
            fragment: decode(fragment, true),
            query: query(params),
        })
    }

    fn q(&self, key: &str) -> &str {
        self.query[key].as_str().unwrap_or("")
    }

    fn first(&self, keys: &[&str]) -> &str {
        keys.iter().find_map(|k| nonempty(self.q(k))).unwrap_or("")
    }

    fn tag(&self, port: impl std::fmt::Display) -> String {
        if self.fragment.is_empty() {
            format!("{}:{port}", self.host)
        } else {
            self.fragment.clone()
        }
    }

    fn base(&self, kind: &str) -> Option<Value> {
        let port = port(self.port)?;
        Some(
            json!({"type":kind,"tag":self.tag(port),"share_link":self.raw,
                    "server":self.host,"server_port":port}),
        )
    }
}

pub(crate) enum Node {
    Valid(Value),
    Placeholder,
}

pub(crate) fn parse(line: &str) -> Option<Node> {
    if let Some(body) = line.strip_prefix("ss://") {
        return protocols::shadowsocks(line, body);
    }
    if let Some(body) = line.strip_prefix("vmess://") {
        return protocols::vmess(line, body);
    }
    let url = Link::new(line)?;
    if placeholder(url.host) {
        return Some(Node::Placeholder);
    }
    let node = match url.scheme.as_str() {
        "vless" | "trojan" | "anytls" => url.tls_proxy(),
        "hy2" | "hysteria2" => url.hysteria(),
        "tuic" => url.tuic(),
        scheme if scheme.starts_with("socks") => url.socks(),
        _ => None,
    }?;
    Some(Node::Valid(node))
}

pub(super) fn single(raw: &str) -> Value {
    let entry = parse(raw);
    let placeholder = matches!(entry, Some(Node::Placeholder));
    let node = if let Some(Node::Valid(value)) = entry {
        value
    } else {
        Value::Null
    };
    json!({"version":1,"kind":"link","outbound":node,"placeholder":placeholder})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn passwords_and_query_strings_decode_differently() {
        assert_eq!(decode("p+%2B%3A%25%zz", false), "p++:%%zz");
        assert_eq!(decode("N+%D0%90%23", true), "N А#");
        assert_eq!(query("p=1&p=hello+there")["p"], "hello there");
    }

    #[test]
    fn exhausted_feeds_are_distinct_from_bad_links() {
        for ip in ["::", "0.0.0.0", "00", "::ffff:0.0.0.0", "[::0]"] {
            assert!(placeholder(ip));
        }
        for ip in ["127.0.0.1", "::1", "0.0.0.1", "localhost", "::ffff:"] {
            assert!(!placeholder(ip));
        }
        assert!(matches!(
            parse("vless://a@[::]:443"),
            Some(Node::Placeholder)
        ));
        assert!(parse("vless://a@host:443?type=kcp").is_none());
    }
}
