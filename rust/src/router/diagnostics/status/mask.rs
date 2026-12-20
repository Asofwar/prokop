use super::*;
use regex_lite::Regex;
use std::net::IpAddr;
const HIDDEN: &str = "MASKED";

fn scheme(value: &str) -> Option<&str> {
    let (name, _) = value.split_once("://")?;
    (name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+.-".contains(&c)))
    .then_some(name)
}
fn masked(raw: &str, private_dns: bool) -> String {
    let scheme = scheme(raw);
    if scheme.is_none() && (raw.starts_with("//") || raw.contains('@')) {
        return HIDDEN.into();
    }
    if raw.chars().any(char::is_control)
        || !private_dns
            && scheme.is_some_and(|v| {
                !v.eq_ignore_ascii_case("https") && !v.eq_ignore_ascii_case("http")
            })
    {
        return HIDDEN.into();
    }
    let pos = scheme.map_or(0, |v| v.len() + 3);
    let mut result = raw[..pos].to_string();
    let (line, fragment) = raw[pos..]
        .split_once('#')
        .map_or((&raw[pos..], false), |(v, _)| (v, true));
    let (line, query) = line
        .split_once('?')
        .map_or((line, false), |(v, _)| (v, true));
    let (auth, path) = line.split_at(line.find('/').unwrap_or(line.len()));
    let host = if let Some((_, host)) = auth.rsplit_once('@') {
        result.push_str("MASKED@");
        host
    } else {
        auth
    };
    let name = host.split(':').next().unwrap_or_default();
    if private_dns
        && name.split('.').count() >= 4
        && !name.bytes().all(|c| c.is_ascii_digit() || c == b'.')
    {
        result.push_str(HIDDEN);
        result.push_str(&host[name.find('.').unwrap_or_default()..])
    } else {
        result.push_str(host)
    }
    result.push_str(if private_dns && !matches!(path, "" | "/") {
        "/MASKED"
    } else {
        path
    });
    if query {
        result.push_str("?MASKED")
    }
    if fragment {
        result.push_str("#MASKED")
    }
    result
}
pub(in crate::router) fn dns(value: &str) -> String {
    if let Some(id) = value.strip_suffix(".dns.nextdns.io") {
        return format!("{}.dns.nextdns.io", "*".repeat(id.len()));
    }
    if let Some(id) = value.strip_prefix("dns.nextdns.io/") {
        return format!("dns.nextdns.io/{}", "*".repeat(id.len()));
    }
    masked(value, true)
}
pub(in crate::router) fn sing_box(v: &mut Value) {
    match v {
        Value::Object(map) => {
            let address = map.get("address").is_some_and(|v| !v.is_null());
            for (key, item) in map {
                if keys::MASKED.contains(&key.as_str()) || key == "port" && address {
                    *item = HIDDEN.into()
                } else {
                    sing_box(item)
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(sing_box),
        Value::String(raw) if scheme(raw).is_some() => *raw = masked(raw, false),
        _ => (),
    }
}
fn scan(line: &str, quote: &mut Option<char>) -> (String, bool) {
    let mut chars = line.chars().peekable();
    let mut value = String::new();
    while let Some(c) = chars.next() {
        if *quote == Some(c) {
            *quote = None
        } else if *quote != Some('\'') && c == '\\' && chars.peek().is_some() {
            value.extend(chars.next())
        } else if quote.is_some() {
            value.push(c)
        } else if matches!(c, '\'' | '"') {
            *quote = Some(c)
        } else if c == '#' {
            return (value, true);
        } else if !matches!(c, ' ' | '\t' | '\r') {
            value.push(c)
        }
    }
    (value, false)
}
struct Filter {
    section: String,
    quote: Option<char>,
    header: Regex,
    option: Regex,
}
impl Filter {
    fn new() -> Result<Self> {
        let re = |s: &str| Regex::new(s).map_err(|_| failed());
        Ok(Self {
            section: String::new(),
            quote: None,
            header: re(
                r#"^[ \t]*(#[ \t#]*)?config[ \t]+([A-Za-z0-9_-]+)([ \t]+['"]?[A-Za-z0-9_-]+['"]?)?[ \t]*$"#,
            )?,
            option: re(r#"^([ \t]*(#[ \t#]*)?(option|list)[ \t]+([A-Za-z0-9_-]+)[ \t]*)(.*)$"#)?,
        })
    }
    fn line(&mut self, line: &str) -> String {
        let rest = line.trim_start_matches([' ', '\t']);
        let indent = &line[..line.len() - rest.len()];
        if let Some(quote) = self.quote {
            scan(line, &mut self.quote);
            return if self.quote.is_none() {
                format!("{indent}{HIDDEN}{quote}")
            } else {
                format!("{indent}{HIDDEN}")
            };
        }
        if let Some(h) = self.header.captures(line) {
            if h.get(1).is_none() {
                self.section = h[2].into()
            }
            return line.into();
        }
        if let Some(m) = self.option.captures(line) {
            let (value, comment) = scan(&m[5], &mut self.quote);
            let key = &m[4];
            let prefix = &m[1];
            let safe = keys::SAFE.contains(&key)
                || match self.section.as_str() {
                    "interface" => keys::WAN.contains(&key),
                    "dnsmasq" => keys::DNS.contains(&key),
                    _ => false,
                };
            if self.quote.is_some() {
                return format!("{prefix}'{HIDDEN}");
            }
            if safe {
                return if comment {
                    format!("{prefix}{}", quoted(&value))
                } else {
                    line.into()
                };
            }
            if keys::URL.contains(&key) {
                return format!("{prefix}{}", quoted(&masked(&value, false)));
            }
            return format!("{prefix}'{HIDDEN}'");
        }
        if rest.is_empty() {
            line.into()
        } else if rest.starts_with('#') {
            format!("{indent}# {HIDDEN}")
        } else {
            format!("{indent}{HIDDEN}")
        }
    }
}
pub(in crate::router) fn config(raw: &str, mode: &str) -> Result<String> {
    let mut filter = Filter::new()?;
    let mut output = String::new();
    let mut include = mode == "prokop-config-masked";
    for line in raw.split_terminator('\n') {
        if mode == "dhcp-dnsmasq-config" {
            if line.starts_with("config ") {
                include = line.split_whitespace().nth(1) == Some("dnsmasq")
            }
            if include {
                output.push_str(line);
                output.push('\n')
            }
            continue;
        }
        if mode == "wan-config-masked" && filter.quote.is_none() {
            let mut fields = line.split_whitespace();
            if fields.next() == Some("config") {
                include = fields.next() == Some("interface") && fields.next() == Some("'wan'")
            }
        }
        let line = filter.line(line);
        if include {
            output.push_str(&line);
            output.push('\n')
        }
    }
    Ok(output)
}
pub(in crate::router) fn response(raw: &str) -> Option<String> {
    // Never return arbitrary text from a remote address-echo service.
    let mut v4 = String::new();
    let mut v6 = String::new();
    for ip in raw.lines().filter_map(|v| v.trim().parse::<IpAddr>().ok()) {
        match ip {
            IpAddr::V4(v) => v4.push_str(&format!("X.X.X.{}\n", v.octets()[3])),
            IpAddr::V6(v) => {
                let [a, b, c, ..] = v.segments();
                v6.push_str(&format!("{a:x}:{b:x}:{c:x}:XXXX:XXXX:XXXX\n"))
            }
        }
    }
    if !v4.is_empty() {
        Some(v4)
    } else {
        (!v6.is_empty()).then_some(v6)
    }
}
