use super::*;
use std::net::{IpAddr, Ipv4Addr};
pub(in crate::router) fn valid_domain(s: &str) -> bool {
    s.len() <= 253
        && s.contains('.')
        && s.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}
fn failure(reason: &str, ms: u64) -> Value {
    json!({"status":if reason=="timeout"{"timeout"}else{"error"},"error":reason,"latency_ms":ms})
}
fn dns(rc: i32, data: &str, ms: u64) -> Value {
    if rc == 127 {
        return failure("tool_missing", ms);
    }
    if rc == 9 || data.contains("timed out") || data.contains("no servers could be reached") {
        return failure("timeout", ms);
    }
    match data
        .split_once("status: ")
        .and_then(|(_, s)| s.split(|c: char| !c.is_ascii_uppercase()).next())
    {
        Some("NOERROR") => {
            for line in data.lines() {
                let mut fields = line.split_whitespace().rev();
                let Some(address) = fields.next() else {
                    continue;
                };
                if fields.next() == Some("A")
                    && fields.next() == Some("IN")
                    && address.parse::<Ipv4Addr>().is_ok()
                {
                    return json!({"status":"ok","error":null,"latency_ms":ms,"address":address});
                }
            }
            failure("no_answer", ms)
        }
        Some("NXDOMAIN") => failure("nxdomain", ms),
        _ => failure("dns_failed", ms),
    }
}
fn http(tcp: bool, rc: i32, data: &str) -> Value {
    let mut fields = data.split_whitespace();
    let mut seconds = || {
        fields
            .next()
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or_default()
    };
    let connect = seconds();
    let total = (seconds() * 1000.) as u64;
    let code = fields.next().and_then(decimal).unwrap_or_default();
    if tcp && connect > 0. {
        return json!({"status":"ok","error":null,"latency_ms":(connect*1000.) as u64});
    }
    if !tcp && rc == 0 && code > 0 {
        return json!({"status":"ok","error":null,"latency_ms":total,"http_code":code});
    }
    failure(
        match rc {
            28 => "timeout",
            6 => "dns_failed",
            7 => "connect_failed",
            35 | 51 | 53 | 54 | 58 | 59 | 60 | 64 | 66 | 77 | 80 | 83 | 90 | 91 => "tls_failed",
            52 | 56 => "no_response",
            127 => "tool_missing",
            _ => "failed",
        },
        total,
    )
}
fn request(host: &str, kind: &str, port: &str) -> Option<(Option<u16>, Vec<String>)> {
    let ip = host.parse::<IpAddr>().ok();
    if ip.is_none() && !valid_domain(host) {
        return None;
    }
    if kind == "DNS" {
        return ip.is_none().then(|| {
            (
                None,
                [
                    "dig",
                    "+timeout=3",
                    "+tries=1",
                    "+noall",
                    "+comments",
                    "+answer",
                    host,
                    "A",
                ]
                .map(String::from)
                .into(),
            )
        });
    }
    let default = match kind {
        "HTTP" => "80",
        "HTTPS" => "443",
        "TCP" => "",
        _ => return None,
    };
    let raw = if port.is_empty() { default } else { port };
    let port = u16::try_from(decimal(raw)?).ok()?;
    if raw.len() > 5 || port == 0 {
        return None;
    }
    let name = if matches!(ip, Some(IpAddr::V6(_))) {
        format!("[{host}]")
    } else {
        host.into()
    };
    let scheme = if kind == "HTTPS" { "https" } else { "http" };
    let url = format!("{scheme}://{name}:{port}/");
    let argv = [
        "curl",
        "-q",
        "-sS",
        "-o",
        "/dev/null",
        "--connect-timeout",
        "4",
        "--max-time",
        if kind == "TCP" { "5" } else { "8" },
        "-w",
        "%{time_connect} %{time_total} %{http_code}",
        &url,
    ]
    .map(String::from);
    Some((Some(port), argv.into()))
}
pub(in crate::router) fn action(_: &Router, args: &[&str]) -> Result<u8> {
    let mode = arg(args, 0);
    if !matches!(mode, "test" | "fixture" | "fixture-args") {
        return Ok(1);
    }
    let host = arg(args, 1);
    let kind = match arg(args, 2) {
        "TLS" => "HTTPS",
        v => v,
    };
    let Some((port, cmd)) = request(host, kind, arg(args, 3)) else {
        println!(
            "{}",
            if mode == "fixture-args" {
                "[]"
            } else {
                r#"{"error":"invalid_input"}"#
            }
        );
        return Ok(1);
    };
    if mode == "fixture-args" {
        println!("{}", json_text(&json!(cmd)));
        return Ok(0);
    }
    let start = std::time::Instant::now();
    let (rc, data) = if mode == "test" {
        Command::new(&cmd[0])
            .args(&cmd[1..])
            .output()
            .map_or((127, String::new()), |o| {
                (
                    o.status.code().unwrap_or(1),
                    String::from_utf8_lossy(&o.stdout).into_owned(),
                )
            })
    } else {
        (
            arg(args, 4).parse().unwrap_or_default(),
            arg(args, 5).to_string(),
        )
    };
    let mut verdict = if kind == "DNS" {
        dns(rc, &data, start.elapsed().as_millis() as u64)
    } else {
        http(kind == "TCP", rc, &data)
    };
    verdict["host"] = host.into();
    verdict["type"] = kind.into();
    verdict["port"] = port.into();
    verdict["origin"] = "router".into();
    println!("{}", json_text(&verdict));
    Ok(0)
}
