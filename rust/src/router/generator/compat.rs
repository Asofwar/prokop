use super::*;

#[derive(Default)]
pub(super) struct Version {
    pub name: String,
    pub xhttp: bool,
    pub modern: bool,
    pub mac: bool,
    pub pins: bool,
    pub extended: Option<[u32; 3]>,
}

pub(in crate::router) fn fragment_delay(delay: &str) -> bool {
    let (n, factor) = if let Some(n) = delay.strip_suffix("ms") {
        (n, 1)
    } else {
        (delay.strip_suffix('s').unwrap_or(""), 1000)
    };
    n.len() <= 5
        && n.bytes().all(|b| b.is_ascii_digit())
        && n.parse::<u32>()
            .is_ok_and(|v| (1..=10000).contains(&(v * factor)))
}

pub(in crate::router) fn sni_valid(host: &str) -> bool {
    (3..=253).contains(&host.len())
        && host
            .rsplit_once('.')
            .is_some_and(|(_, tld)| tld.as_bytes().first().is_some_and(u8::is_ascii_lowercase))
        && host.split('.').all(|p| {
            (1..=63).contains(&p.len())
                && !p.starts_with('-')
                && !p.ends_with('-')
                && p.bytes()
                    .all(|c| c == b'-' || c.is_ascii_digit() || c.is_ascii_lowercase())
        })
}
pub(in crate::router) fn spoof_method(method: &str) -> bool {
    matches!(
        method,
        "wrong-sequence" | "wrong-checksum" | "wrong-ack" | "wrong-md5" | "wrong-timestamp"
    )
}

fn triple(s: &str) -> Option<([u32; 3], &str)> {
    let mut parts = s.splitn(3, '.');
    let a = parts.next()?.parse().ok()?;
    let b = parts.next()?.parse().ok()?;
    let tail = parts.next()?;
    let n = tail.bytes().take_while(u8::is_ascii_digit).count();
    Some(([a, b, tail[..n].parse().ok()?], &tail[n..]))
}

pub(super) fn xhttp(v: &Value) -> bool {
    v["transport"].s("type").eq_ignore_ascii_case("xhttp")
}

fn encrypted(v: &Value) -> bool {
    v.s("type").eq_ignore_ascii_case("vless") && !matches!(v.s("encryption").as_str(), "" | "none")
}

// Extended 2.7.4 parses a short triplet as padding before decoding keys.
// Keep the older grammar for unknown versions and after the first key.
fn numeric_padding(s: &str) -> bool {
    if s.len() >= 20 {
        return false;
    }
    let mut fields = s.split('-');
    (0..3).all(|_| {
        fields
            .next()
            .is_some_and(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    }) && fields.next().is_none()
}

pub(super) fn encryption_error(value: &str, version: &Version) -> &'static str {
    let fields: Vec<_> = value.trim().split('.').collect();
    if fields.len() < 4 {
        return "missing components";
    }
    if fields[0] != "mlkem768x25519plus" {
        return "unsupported prefix";
    }
    if !matches!(fields[1], "native" | "xorpub" | "random") {
        return "unknown mode";
    }
    if !matches!(fields[2], "0rtt" | "1rtt") {
        return "unsupported RTT value";
    }
    let modern = version.extended([2, 7, 4], false);
    let mut seen = false;
    for field in &fields[3..] {
        let key = field.trim();
        if key.is_empty() {
            return "empty segment";
        }
        if !seen && modern && numeric_padding(key) {
            continue;
        }
        if key.len() % 4 != 1
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            if !matches!(key.len() * 3 / 4, 32 | 1184) {
                return "invalid key length";
            }
            seen = true;
        } else if seen {
            return "invalid key";
        }
    }
    if seen {
        ""
    } else {
        "no keys"
    }
}

fn bounds(v: &Value) -> (i64, i64) {
    if v.is_object() {
        return (v.number("from", 0), v.number("to", 0));
    }
    if let Some(n) = v.as_f64() {
        return (n as i64, n as i64);
    }
    let s = v.as_str().unwrap_or_default().trim();
    let (lo, hi) = s.split_once('-').unwrap_or((s, s));
    (
        lo.parse().unwrap_or_default(),
        hi.parse().unwrap_or_default(),
    )
}

fn valid_session(v: &Value) -> bool {
    let t = v.s("session_id_table");
    let alphabet = match t.as_str() {
        "ALPHABET" | "alphabet" => 26,
        "Alphabet" => 52,
        "BASE36" | "base36" => 36,
        "Base62" => 62,
        "HEX" | "hex" => 16,
        "number" => 10,
        s if !s.is_empty() && s.bytes().all(|b| (32..=126).contains(&b)) => s.len(),
        _ => return false,
    };
    let (a, b) = bounds(&v["session_id_length"]);
    if a <= 0 || b < a {
        return false;
    }
    if alphabet == 1 {
        return b - a >= i64::from(i32::MAX);
    }
    // Every alphabet with at least two symbols has enough combinations
    // at length 31. Avoid iterating an attacker-supplied upper bound.
    b >= 31
        || (a..=b)
            .map(|n| (alphabet as f64).powi(n as i32))
            .sum::<f64>()
            >= 2147483648.
}

fn refused(v: &mut Value, notes: &mut Vec<&str>) {
    if v.get("session_id_table").is_some() && !valid_session(v) {
        remove(v, "session_id_table");
        remove(v, "session_id_length");
        notes.push("session_id_table");
    }
    if v["mode"] == "stream-one" && v.get("download").is_some() {
        remove(v, "download");
        notes.push("download");
    }
    if bounds(&v["xmux"]["max_connections"]).1 > 0 && bounds(&v["xmux"]["max_concurrency"]).1 > 0 {
        remove(&mut v["xmux"], "max_connections");
        notes.push("xmux.max_connections");
    }
}

fn ranges(v: &mut Value, keys: &[&str]) {
    for &key in keys {
        if let Some(n) = v[key].as_f64().filter(|n| n.fract() == 0.0) {
            set(v, key, format!("{n:.0}-{n:.0}"));
        }
    }
}

impl Version {
    pub fn new(input: &str, xhttp: &str) -> Self {
        let raw = input.strip_prefix('v').unwrap_or(input);
        let prefix = raw.splitn(3, '.').take(2).collect::<Vec<_>>();
        let version = if raw.matches('.').count() >= 2 {
            prefix[0]
                .parse::<u32>()
                .ok()
                .zip(prefix[1].parse::<u32>().ok())
        } else {
            None
        };
        let modern = version.is_some_and(|v| v >= (1, 14));
        let pins = triple(raw).is_some_and(|(v, tail)| {
            v > [1, 15, 0]
                || v == [1, 15, 0]
                    && !["-alpha", "-beta", "-rc"]
                        .iter()
                        .any(|s| tail.starts_with(s))
        });
        Self {
            name: input.into(),
            modern,
            mac: version.is_none() || modern,
            pins,
            xhttp: xhttp.is_empty() || yes(xhttp),
            extended: input
                .split_once("-extended-")
                .and_then(|(_, part)| triple(part).map(|v| v.0)),
        }
    }

    pub fn extended(&self, min: [u32; 3], unknown: bool) -> bool {
        self.xhttp && self.extended.map(|v| v >= min).unwrap_or(unknown)
    }

    pub fn encryption(&self, v: &Value) -> Option<String> {
        if !encrypted(v) {
            return None;
        }
        if !self.xhttp {
            return Some("VLESS encryption requires sing-box-extended".into());
        }
        if !self.extended([2, 0, 0], true) {
            return Some("VLESS encryption requires sing-box-extended 2.0.0 or newer".into());
        }
        let err = encryption_error(&v.s("encryption"), self);
        (!err.is_empty()).then(|| format!("invalid VLESS encryption value ({err})"))
    }

    pub fn explicit(&self, v: &Value, source: &str, name: &str) -> Result<()> {
        if !self.xhttp && (xhttp(v) || encrypted(v)) {
            let what = if xhttp(v) {
                "XHTTP transport"
            } else {
                "VLESS encryption"
            };
            return Err(invalid(format!(
                "{source} '{name}' uses {what}, but sing-box-extended is not installed"
            )));
        }
        if let Some(err) = self.encryption(v) {
            return Err(invalid(format!("{source} '{name}': {err}")));
        }
        Ok(())
    }

    pub fn pin(&self, v: &mut Value, name: &str) {
        if v["tls"].items("certificate_sha256").is_empty() {
            return;
        }
        if self.pins {
            remove(&mut v["tls"], "insecure");
        } else {
            remove(&mut v["tls"], "certificate_sha256");
            let reason = if v["tls"]["insecure"] == true {
                "the node skips certificate verification, as its link allows"
            } else {
                "the node connects with the usual certificate verification"
            };
            eprintln!(
                "certificate pin of '{name}' left out: it needs sing-box 1.15.0 or newer; {reason}"
            );
        }
    }

    fn unsupported(&self, v: &mut Value, notes: &mut Vec<&'static str>) {
        if !v.is_object() {
            return;
        }
        if !self.extended([1, 6, 0], false) {
            ranges(
                v,
                &[
                    "x_padding_bytes",
                    "sc_max_each_post_bytes",
                    "sc_min_posts_interval_ms",
                    "sc_stream_up_server_secs",
                ],
            );
            if let Some(m) = v.get_mut("xmux") {
                ranges(
                    m,
                    &[
                        "max_concurrency",
                        "max_connections",
                        "c_max_reuse_times",
                        "h_max_request_times",
                        "h_max_reusable_secs",
                    ],
                );
            }
        }
        for (version,unknown,keys) in [
            ([1,1,0],true,"sc_max_buffered_posts no_sse_header"),
            ([1,6,0],false,"uplink_http_method session_placement session_key seq_placement seq_key uplink_data_placement uplink_data_key uplink_chunk_size x_padding_obfs_mode x_padding_key x_padding_header x_padding_placement x_padding_method"),
            ([2,5,0],false,"session_id_table session_id_length"),
        ]{
            if self.extended(version,unknown){continue}
            for key in keys.split_ascii_whitespace(){
                if v.get(key).is_some(){remove(v,key);notes.push(key);}
            }
        }
    }

    pub fn finish(&self, cfg: &mut Value) -> Result<()> {
        let mut seen = HashSet::new();
        for v in array(&mut cfg["outbounds"]) {
            if !v.is_object() {
                return Err(invalid("generated sing-box outbound is not an object"));
            }
            let name = v.s("tag");
            if name.is_empty() {
                return Err(invalid("generated sing-box outbound has an empty tag"));
            }
            if !seen.insert(name.clone()) {
                return Err(invalid(format!(
                    "generated sing-box config has duplicate outbound tag '{name}'"
                )));
            }
            if xhttp(v) {
                let x = &mut v["transport"];
                let mut reject = Vec::new();
                let mut drop = Vec::new();
                refused(x, &mut reject);
                self.unsupported(x, &mut drop);
                if let Some(nested) = x.get_mut("download") {
                    refused(nested, &mut reject);
                    self.unsupported(nested, &mut drop);
                }
                for (why, mut keys) in [
                    (
                        "that sing-box refuses for the whole configuration were left out",
                        reject,
                    ),
                    ("need a newer sing-box-extended and were left out", drop),
                ] {
                    if !keys.is_empty() {
                        let mut seen = HashSet::new();
                        keys.retain(|k| seen.insert(*k));
                        eprintln!(
                            "xHTTP settings of outbound '{name}' {why}: {}",
                            keys.join(", ")
                        );
                    }
                }
            }
        }
        Ok(())
    }
}

impl Version {
    pub(super) fn dpi(&self, s: &Value, name: &str) -> Value {
        let mut result = json!({});
        let fragment = s.s("singbox_dpi_fragment");
        let fragment = fragment.trim();
        if matches!(fragment, "tcp" | "record" | "both") {
            if triple(self.name.trim_start_matches('v')).is_some_and(|(v, _)| v < [1, 12, 0]) {
                eprintln!(
                    "rule '{name}': TLS fragmentation needs sing-box 1.12.0 or newer; not applied"
                );
            } else {
                if matches!(fragment, "tcp" | "both") {
                    set(&mut result, "tls_fragment", true);
                    let raw = s.s("singbox_dpi_fragment_fallback_delay");
                    let delay = raw.trim();
                    if fragment_delay(delay) {
                        set(&mut result, "tls_fragment_fallback_delay", delay);
                    }
                }
                if matches!(fragment, "record" | "both") {
                    set(&mut result, "tls_record_fragment", true);
                }
            }
        }
        let host = s.s("singbox_dpi_spoof_sni");
        let host = host.trim();
        if !host.is_empty() {
            let m = s.s("singbox_dpi_spoof_method");
            let method = if m.trim().is_empty() {
                "wrong-sequence"
            } else {
                m.trim()
            };
            let valid = sni_valid(host);
            if !self.modern {
                eprintln!("rule '{name}': TLS spoof needs sing-box 1.14.0 or newer; not applied");
            } else if !valid || !spoof_method(method) {
                eprintln!("rule '{name}': TLS spoof domain or method is invalid; not applied");
            } else {
                set(&mut result, "tls_spoof", host);
                set(&mut result, "tls_spoof_method", method);
            }
        }
        result
    }
}

#[test]
fn literal_sni_and_fallback_intervals() {
    for input in [
        "example.com",
        "vk.com",
        "a-b.c.example.org",
        "xn--80ak6aa92e.xn--p1ai",
    ] {
        assert!(sni_valid(input), "{input}");
    }
    for input in [
        "",
        "com",
        "Example.com",
        "1.2.3.4",
        "example.com.",
        ".example.com",
        "https://x.com",
        "x.com:443",
        "x.com/p",
        "-x.com",
        "x-.com",
        "x..com",
        "exa mple.com",
        "x.123",
    ] {
        assert!(!sni_valid(input), "{input}");
    }
    for valid in ["500ms", "1s", "10s"] {
        assert!(fragment_delay(valid), "{valid}");
    }
    for invalid in ["", "0ms", "11s", "500", "1.5s", "1m", "-1ms", " 5ms"] {
        assert!(!fragment_delay(invalid), "{invalid}");
    }
}
