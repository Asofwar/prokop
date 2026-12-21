use super::*;
pub(super) mod scenarios;
pub(super) mod urltest;

pub(super) fn hot_update(settings: &Value) -> bool {
    let v = settings.s("subscription_hot_update");
    yes(v.trim()) || v.trim().eq_ignore_ascii_case("enabled")
}
pub(super) fn yes(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

pub(super) fn text(value: &Value) -> String {
    as_string(value).into_owned()
}

pub(super) fn values(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub(super) fn strings(value: &Value) -> Vec<String> {
    values(value).iter().map(text).collect()
}

/// JSON outbounds and filter expressions are indivisible even when a
/// scalar contains spaces. UCI word lists use Options::list instead.
pub(super) fn entries(value: &Value) -> Vec<String> {
    match value {
        Value::Array(_) => strings(value),
        Value::Null => vec![],
        v => {
            let item = text(v);
            if item.is_empty() {
                vec![]
            } else {
                vec![item]
            }
        }
    }
}

pub(super) trait Options {
    fn opt(&self, key: &str, fallback: &str) -> String;
    fn s(&self, key: &str) -> String {
        self.opt(key, "")
    }
    fn flag(&self, key: &str, default: bool) -> bool {
        yes(&self.opt(key, if default { "1" } else { "0" }))
    }
    fn on(&self, key: &str) -> bool {
        self.flag(key, false)
    }
    fn number(&self, key: &str, default: i64) -> i64 {
        let v = self.s(key);
        if v.bytes().all(|b| b.is_ascii_digit()) {
            v.parse().unwrap_or(default)
        } else {
            default
        }
    }
    fn list(&self, key: &str) -> Vec<String>;
    fn items(&self, key: &str) -> &[Value];
}

impl Options for Value {
    fn opt(&self, key: &str, default: &str) -> String {
        match &self[key] {
            Value::Null => default.to_string(),
            Value::Array(_) => strings(&self[key]).join(" "),
            v => text(v),
        }
    }
    fn list(&self, key: &str) -> Vec<String> {
        if self[key].is_array() {
            return strings(&self[key]);
        }
        let s = self.s(key);
        if s.trim().is_empty() {
            vec![]
        } else {
            s.trim().split(' ').map(str::to_owned).collect()
        }
    }
    fn items(&self, key: &str) -> &[Value] {
        values(&self[key])
    }
}

pub(super) fn strip_internal(v: &mut Value) {
    match v {
        Value::Object(o) => o.retain(|k, child| {
            if k.starts_with("__") {
                return false;
            }
            strip_internal(child);
            true
        }),
        Value::Array(a) => a.iter_mut().for_each(strip_internal),
        _ => {}
    }
}

pub(super) fn set(v: &mut Value, key: &str, value: impl Into<Value>) {
    v[key] = value.into();
}

pub(super) fn remove(v: &mut Value, key: &str) {
    if let Some(o) = v.as_object_mut() {
        o.shift_remove(key);
    }
}

pub(super) fn array(v: &mut Value) -> &mut Vec<Value> {
    if let Value::Array(items) = v {
        return items;
    }
    *v = Value::Array(Vec::new());
    array(v)
}

pub(super) const DEFAULT_DNS_ADDRESS: &str = "127.0.0.42";
pub(super) const FAKEIP_IPV4: &str = "198.18.0.0/15";
pub(super) const FAKEIP_IPV6: &str = "fc00::/18";
pub(super) const FAKEIP_TEST_DOMAIN: &str = "fakeip.podkop.fyi";
pub(super) const IP_TEST_DOMAIN: &str = "ip.podkop.fyi";

pub(super) fn dns_address() -> String {
    env_or("SB_DNS_INBOUND_ADDRESS", DEFAULT_DNS_ADDRESS)
}

pub(super) fn ipv6_available() -> bool {
    let root = env_or("PROKOP_IPV6_SYSCTL_DIR", "/proc/sys/net/ipv6");
    !["all", "lo"].iter().any(|name| {
        fs::read_to_string(format!("{root}/conf/{name}/disable_ipv6"))
            .is_ok_and(|s| s.trim() == "1")
    })
}

pub(super) fn connection(action: &str) -> bool {
    matches!(action, "connection" | "proxy" | "outbound" | "vpn")
}

pub(super) const RESERVED: &[&str] = &[
    "dns-server",
    "fakeip-server",
    "bootstrap-dns-server",
    "dnsmasq-server",
    "fakeip-dns-rule-tag",
    "fakeip-ruleset-dns-rule-tag",
    "service-fakeip-dns-rule-tag",
    "tproxy-in",
    "tproxy6-in",
    "dns-in",
    "source-dns-in",
    "devices-dns-in",
    "service-mixed-in",
    "direct-proxy-in",
    "direct-proxy-out",
    "direct-out",
    "bypass-out",
];

pub(super) fn tag(base: &str, suffix: &str) -> String {
    let mut name = format!("{base}-{suffix}");
    if RESERVED.contains(&name.as_str()) {
        name.push_str("-1");
    }
    name
}

pub(super) fn out_tag(base: &str) -> String {
    tag(base, "out")
}

pub(super) fn native_port(name: &str) -> i64 {
    20000
        + name
            .bytes()
            .fold(0i64, |v, c| (31 * v + i64::from(c)) % 10000)
}

pub(super) fn duration(s: &str) -> Option<f64> {
    parse_duration(s, false)
}

pub(super) fn check_seconds(s: &str) -> Option<f64> {
    parse_duration(s, true)
        .filter(|n| n.is_finite() && *n > 0.0)
        .map(f64::round)
}

fn parse_duration(mut s: &str, strict: bool) -> Option<f64> {
    if s.is_empty() {
        return None;
    }
    if !strict && s.bytes().all(|b| b.is_ascii_digit()) {
        return s.parse().ok();
    }
    let mut total = 0.;
    while !s.is_empty() {
        let len = s
            .bytes()
            .take_while(|b| b.is_ascii_digit() || *b == b'.')
            .count();
        if strict && (s[..len].starts_with('.') || s[..len].ends_with('.')) {
            return None;
        }
        let n = s[..len].parse::<f64>().ok()?;
        s = &s[len..];
        let (unit, multiplier) = [
            ("ns", 1e-9),
            ("us", 1e-6),
            ("ms", 1e-3),
            ("s", 1.),
            ("m", 60.),
            ("h", 3600.),
            ("d", 86400.),
        ]
        .into_iter()
        .find(|(unit, _)| s.starts_with(unit))?;
        total += n * multiplier;
        s = &s[unit.len()..];
    }
    Some(total)
}

pub(super) fn hash12(input: &str) -> String {
    let hash = |start: u32, step: u32| {
        input
            .bytes()
            .fold(start, |n, b| n.wrapping_mul(step).wrapping_add(b as u32))
            & 0xffffff
    };
    format!("{:06x}{:06x}", hash(2166136261, 33), hash(16777619, 131))
}

// Cron, interactive update checks and subscription refresh must agree
// on rounding and the grace window, including at an interval boundary.
pub(super) fn update_seconds(value: &str) -> Option<u64> {
    let x = duration(value)?;
    if !x.is_finite() || x <= 0. || !value.ends_with(['s', 'm', 'h', 'd']) {
        return None;
    }
    // Every decimal component has digits on both sides of its point.
    let bytes = value.as_bytes();
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'.'
            && (i == 0
                || !bytes[i - 1].is_ascii_digit()
                || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            return None;
        }
    }
    Some(x.round() as u64)
}
pub(super) fn timestamp() -> Option<u64> {
    decimal(output("date", &["+%s"]).trim())
}
pub(super) fn due_at(now: Option<u64>, last: Option<u64>, interval: Option<u64>) -> Option<bool> {
    let now = now?;
    let interval = interval.filter(|n| *n > 0)?;
    let last = last.unwrap_or_default();
    Some(last == 0 || now.saturating_sub(last) >= interval - (interval / 10).min(300))
}
