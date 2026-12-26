//! Shared application-check policy for generation and running selectors.
//! Keep "no usable measurement" distinct from a failed endpoint.
use super::*;

pub(super) const DEFAULT_URL: &str = "https://www.gstatic.com/generate_204";

pub(super) fn bounded(v: &str, default: u64, lo: u64, hi: u64) -> Option<u64> {
    let v = v.trim();
    if v.is_empty() {
        return Some(default);
    }
    decimal(v).filter(|n| (lo..=hi).contains(n))
}
pub(super) fn valid_url(url: &str) -> bool {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .is_some_and(|s| !s.is_empty() && !s.chars().any(|c| c.is_whitespace() || c.is_control()))
}
pub(super) fn valid_expect(pattern: &str) -> bool {
    matches!(
        pattern.as_bytes(),
        [b'1'..=b'5', b'0'..=b'9' | b'x', b'0'..=b'9' | b'x']
    )
}
pub(super) fn profile(source: &Value, settings: bool) -> Option<Value> {
    let field = |key: &str| {
        if !settings {
            return source.s(key);
        }
        if key == "mode" {
            source.s("app_check")
        } else {
            source.s(&format!("app_check_{key}"))
        }
    };
    let mode = field("mode").trim().to_ascii_lowercase();
    if !matches!(mode.as_str(), "observe" | "enforce") {
        return None;
    }
    let url = field("url").trim().to_string();
    let mut expect = field("expect").trim().to_ascii_lowercase();
    if expect.is_empty() {
        expect = "2xx".into()
    }
    if !valid_url(&url) || !valid_expect(&expect) {
        return None;
    }
    let min = bounded(&field("min_bytes"), 0, 0, 1 << 30)?;
    let max = bounded(&field("max_time"), 15, 1, 120)?;
    let section = source.s(if settings { ".name" } else { "section" });
    let mut app = json!({"section":section,"mode":mode,"url":url,"expect":expect,"min_bytes":min,"max_time":max});
    if (settings && source.s("app_check_stable") == "1")
        || (!settings && source["stable"].is_object())
    {
        let mut stable = json!({});
        for (key, default, lo, hi) in [
            ("failures", 3, 2, 10),
            ("recovery", 2, 1, 10),
            ("interval", 180, 30, 3600),
            ("hold", 300, 0, 86400),
            ("quarantine", 300, 30, 86400),
            ("switches", 3, 1, 60),
            ("max_bytes", 1 << 20, 1, 1 << 26),
        ] {
            let s = if settings {
                field(key)
            } else {
                source["stable"].s(key)
            };
            stable[key] = bounded(&s, default, lo, hi)?.into();
        }
        if min > stable["max_bytes"].as_u64()? {
            return None;
        }
        app["stable"] = stable;
    }
    Some(app)
}
pub(super) fn classify(exit: i32, output: &str, expect: &str, min: u64) -> Value {
    let mut fields = output.split_ascii_whitespace();
    let code = fields.next().unwrap_or_default();
    let bytes = fields.next().and_then(decimal).unwrap_or_default();
    let mut seconds = || fields.next().and_then(|v| v.parse::<f64>().ok());
    let (total, first_byte) = (seconds(), seconds());
    let matches = code.len() == 3
        && expect.len() == 3
        && code
            .bytes()
            .zip(expect.bytes())
            .all(|(c, p)| p == b'x' || p == c);
    let (status, reason) = match exit {
        0 if !matches => ("failure", "http_status"),
        0 if bytes < min => ("failure", "short_body"),
        0 => ("success", ""),
        5 | 7 => ("inconclusive", "probe_inbound_unreachable"),
        126 | 127 => ("inconclusive", "curl_missing"),
        1..=4 | 23 | 26 | 27 | 43 | 48 | 101.. => ("inconclusive", "curl_error"),
        28 => ("failure", "timeout"),
        _ => ("failure", "transfer_failed"),
    };
    json!({"status":status,"reason":reason,"http_code":code,"bytes":bytes,"seconds":total,"first_byte":first_byte,"curl_exit":exit})
}
pub(super) fn request(proxy: &str, profile: &Value) -> Value {
    let mut cmd = command("curl", &["-q", "--globoff", "--noproxy", ""]);
    if let Some(limit) = profile["stable"]["max_bytes"].as_u64().filter(|v| *v > 0) {
        cmd.args([
            "--max-filesize",
            &limit.to_string(),
            "--range",
            &format!("0-{}", limit - 1),
        ]);
    }
    cmd.args([
        "-sS",
        "-o",
        "/dev/null",
        "-w",
        "%{http_code} %{size_download} %{time_total} %{time_starttransfer}",
        "--max-time",
        &profile.s("max_time"),
        "-x",
        proxy,
        &profile.s("url"),
    ]);
    let (status, output) = match cmd.stderr(Stdio::null()).output() {
        Ok(out) => (
            out.status.code().unwrap_or(127),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        ),
        Err(_) => (127, String::new()),
    };
    classify(
        status,
        &output,
        &profile.s("expect"),
        profile["min_bytes"].as_u64().unwrap_or_default(),
    )
}
