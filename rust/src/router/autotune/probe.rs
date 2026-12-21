//! TCP/TLS evidence. Probe reports are single records, not curl exit codes:
//! a size limit after a valid HTTP response is different from a cut-off.
use super::*;
use std::net::Ipv4Addr;
pub(super) const DEFAULT_BYTES: u64 = 32768;
pub(super) const FLOOR: u64 = 20480;
pub(super) const MAX_BYTES: u64 = 65536;
const FIELDS:&str="%{exitcode}|%{local_port}|%{remote_ip}|%{http_code}|%{time_connect}|%{time_appconnect}|%{time_starttransfer}|%{time_total}|%{size_download}|%{errormsg}";

pub(super) fn valid_host(s: &str) -> bool {
    diagnostics::connectivity::valid_domain(s)
        && s.rsplit_once('.')
            .is_some_and(|(_, tld)| tld.len() >= 2 && tld.bytes().any(|b| b.is_ascii_alphabetic()))
}
pub(super) fn ipv4(ip: &str) -> bool {
    ip.parse::<Ipv4Addr>().is_ok()
}
pub(super) fn public(ip: &str) -> bool {
    let Ok(addr) = ip.parse::<Ipv4Addr>() else {
        return false;
    };
    !matches!(
        addr.octets(),
        [0 | 10 | 127 | 224..=255, ..]
            | [100, 64..=127, ..]
            | [169, 254, ..]
            | [172, 16..=31, ..]
            | [192, 168, ..]
            | [198, 18 | 19, ..]
    )
}
pub(super) fn lookup(host: &str, resolver: Option<&str>) -> Vec<String> {
    if !valid_host(host) {
        return vec![];
    }
    let mut cmd = command(
        &env_or("PROKOP_AUTOTUNE_DIG", "dig"),
        &["+short", "+time=2", "+tries=1"],
    );
    if let Some(ip) = resolver {
        cmd.arg(format!("@{ip}"));
    }
    let response = cmd.args([host, "A"]).output();
    let Ok(v) = response else { return vec![] };
    String::from_utf8_lossy(&v.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| ipv4(s))
        .map(str::to_string)
        .collect()
}
pub(super) fn resolve(host: &str, resolver: &str) -> Value {
    if !valid_host(host) {
        return json!({"status":"failed","reason":"invalid_host"});
    }
    if !ipv4(resolver) {
        return json!({"status":"failed","reason":"invalid_resolver"});
    }
    let (addresses, rejected): (Vec<_>, Vec<_>) = lookup(host, Some(resolver))
        .into_iter()
        .partition(|s| public(s));
    let reason = if !addresses.is_empty() {
        None
    } else if !rejected.is_empty() {
        Some("non_public_answer")
    } else {
        Some("no_address")
    };
    json!({"status":if reason.is_none(){"ok"}else{"dns_failure"},"reason":reason,"resolver":resolver,"addresses":addresses,"rejected":rejected})
}
pub(super) fn production_dns(host: &str) -> Value {
    let answers = lookup(host, None);
    json!({"answers":answers.len(),"ip":answers.first(),"fakeip":!answers.is_empty() && answers.iter().all(|s|routing::fakeip(s))})
}
fn seconds(s: &str) -> f64 {
    let s = s.trim();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(s)
        && !s
            .split_once('.')
            .is_some_and(|(a, b)| digits(a) && digits(b))
    {
        return 0.;
    }
    s.parse().unwrap_or(0.)
}
fn ms(s: &str) -> u64 {
    (seconds(s) * 1000.).round() as u64
}
fn classify(code: i64, tcp: &str, tls: &str, http: u64, error: &str) -> Value {
    let connected = seconds(tcp) > 0.;
    let handshaken = seconds(tls) > 0.;
    let message = error.to_ascii_lowercase();
    let has = |values: &[&str]| values.iter().any(|v| message.contains(v));
    let reset = has(&["reset", "broken pipe", "connection aborted"]);
    let na = "not_attempted";
    let (class, connect, tls, http) = match code {
        0 | 63 if code == 0 || handshaken && http > 0 => {
            if http > 0 {
                ("success", "ok", "ok", "ok")
            } else {
                ("http_transport_failure", "ok", "ok", "failed")
            }
        }
        6 => ("dns_failure", na, na, na),
        4 | 1 | 35 | 59
            if code == 4 || has(&["not supported", "not yet supported", "unsupported"]) =>
        {
            ("local_unsupported", na, na, na)
        }
        45 => ("local_port_unavailable", na, na, na),
        7 if reset || has(&["refused"]) => ("tcp_reset", "reset", na, na),
        7 if has(&["timed out", "timeout"]) => ("connect_timeout", "timeout", na, na),
        7 => ("connect_failure", "failed", na, na),
        28 if !connected => ("connect_timeout", "timeout", na, na),
        28 if !handshaken => ("tls_failure", "ok", "timeout", na),
        28 => ("http_transport_failure", "ok", "ok", "timeout"),
        _ if !connected && reset => ("tcp_reset", "reset", na, na),
        _ if !connected => ("connect_failure", "failed", na, na),
        51 | 60 => (
            if has(&[
                "not yet valid",
                "expired",
                "badcert_future",
                "date error",
                "validity",
            ]) {
                "clock_problem"
            } else {
                "cert_mismatch"
            },
            "ok",
            "failed",
            na,
        ),
        _ if handshaken => (
            "http_transport_failure",
            "ok",
            "ok",
            if reset { "reset" } else { "failed" },
        ),
        35 | 53 | 54 | 58 | 59 | 64 | 66 | 77 | 80 | 82 | 83 | 90 | 91 | 98 | 8 | 16 | 18 | 52
        | 55 | 56 | 92 | 95 => {
            if reset {
                ("tcp_reset", "ok", "reset", na)
            } else {
                ("tls_failure", "ok", "failed", na)
            }
        }
        _ => ("unknown_failure", "ok", na, na),
    };
    json!({"class":class,"connect":connect,"tls":tls,"http":http})
}
fn transfer(record: &mut Value, min: u64) {
    if min == 0 {
        set(record, "cut_check", "not_checked");
        return;
    }
    set(record, "min_bytes", min);
    let check = if record["size_download"].as_u64().unwrap_or(0) >= min && record["tls"] == "ok" {
        if record["class"] != "success" {
            set(record, "class", "success");
            set(record, "http", "ok");
            set(record, "transfer_ended", "after_threshold");
        }
        "passed"
    } else if record["class"] == "success" {
        "unverified"
    } else if record["tls"] == "ok" && record["class"] == "http_transport_failure" {
        set(record, "class", "transfer_cut");
        "cut"
    } else {
        "not_reached"
    };
    set(record, "cut_check", check);
}
pub(super) fn handshake(record: &mut Value, syn_acks: Option<u64>) {
    record["syn_acks"] = json!(syn_acks);
    if syn_acks.is_some_and(|n| n > 0)
        && record["class"] == "connect_timeout"
        && record["curl_exit_code"] == 28
    {
        set(record, "class", "tls_failure");
        set(record, "connect", "ok");
        set(record, "tls", "timeout");
        set(record, "connect_evidence", "syn_ack");
    }
}
pub(super) fn run(options: &Value) -> Value {
    let host = options.s("host");
    let production = options.on("production");
    let ip = if production {
        String::new()
    } else {
        options.s("ip")
    };
    let mut path = options.s("path");
    if path.is_empty() {
        path = "/".into();
    }
    let handshake_only = !production && options.on("handshake");
    let min = decimal(&options.s("min_bytes")).unwrap_or(0);
    let sni = if production {
        host.clone()
    } else {
        options.opt("sni", &host)
    };
    let tls = options.s("tls");
    if !valid_host(&host)
        || !production && !ipv4(&ip)
        || !path.starts_with('/')
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._~/-".contains(&b))
        || !valid_host(&sni)
        || min != 0 && !(FLOOR..=MAX_BYTES).contains(&min)
        || !matches!(tls.as_str(), "" | "1.2" | "1.3")
    {
        return json!({"class":"invalid_input"});
    }
    let mut cmd = command(
        &env_or("PROKOP_AUTOTUNE_CURL", "curl"),
        &[
            "-q",
            "-s",
            "-o",
            "/dev/null",
            "--ipv4",
            "--noproxy",
            "*",
            "--proto",
        ],
    );
    if handshake_only {
        cmd.args(["=ftp", "--connect-timeout", "3", "--max-time", "3"]);
    } else {
        cmd.args([
            "=https",
            "--connect-timeout",
            "5",
            "--max-time",
            "10",
            "--max-filesize",
            &MAX_BYTES.to_string(),
        ]);
    }
    cmd.args(["-w", FIELDS]);
    if !handshake_only {
        if min > 0 {
            cmd.args(["--range", &format!("0-{}", MAX_BYTES - 1)]);
        }
        if tls == "1.2" {
            cmd.args(["--tls-max", "1.2"]);
        }
        if tls == "1.3" {
            cmd.arg("--tlsv1.3");
        }
    }
    if !production {
        cmd.args(["--resolve", &format!("{sni}:443:{ip}")]);
        let ports = options.s("port_range");
        if !ports.is_empty() {
            cmd.args(["--local-port", &ports]);
        }
    }
    cmd.arg(if handshake_only {
        format!("ftp://{sni}:443/")
    } else {
        format!("https://{sni}{path}")
    });
    let output = cmd.output().ok();
    let raw = output
        .as_ref()
        .map(|r| String::from_utf8_lossy(&r.stdout))
        .unwrap_or_default();
    let fields: Vec<_> = raw
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .splitn(10, '|')
        .collect();
    let f = |i| arg(&fields, i);
    let number = |i| decimal(f(i));
    let code = number(0)
        .and_then(|n| i64::try_from(n).ok())
        .or_else(|| output.as_ref()?.status.code().map(i64::from))
        .unwrap_or(-1);
    let error: String = f(9)
        .bytes()
        .take(160)
        .map(|b| {
            if (32..=126).contains(&b) {
                b as char
            } else {
                ' '
            }
        })
        .collect();
    let http = number(3).unwrap_or_default();
    let mut record = json!({
        "host":host,"resolved_ip":(!ip.is_empty()).then_some(&ip),"path":path,"production":production,
        "local_port":number(1),"remote_ip":ipv4(f(2)).then(||f(2)),"http_status":http,
        "time_connect_ms":ms(f(4)),"time_appconnect_ms":ms(f(5)),
        "time_starttransfer_ms":ms(f(6)),"time_total_ms":ms(f(7)),
        "size_download":number(8).unwrap_or(0),"curl_exit_code":code,"error":error
    });
    if sni != host {
        set(&mut record, "sni", sni);
    }
    if !tls.is_empty() {
        set(&mut record, "tls_version", tls);
    }
    let class = classify(code, f(4), f(5), http, f(9));
    for key in ["class", "connect", "tls", "http"] {
        record[key] = class[key].clone();
    }
    if handshake_only {
        set(&mut record, "handshake", true);
        if seconds(f(4)) > 0. {
            set(&mut record, "class", "success");
            set(&mut record, "connect", "ok");
            set(&mut record, "tls", "not_attempted");
            set(&mut record, "http", "not_attempted");
        }
    } else {
        transfer(&mut record, min);
    }
    record
}
pub(in crate::router) fn action(_: &Router, args: &[&str]) -> Result<u8> {
    let a = |i| arg(args, i);
    let output=match a(0){
        "resolve"=>resolve(a(1),a(2)),
        "probe"=>run(&json!({"host":a(1),"ip":a(2),"port_range":a(3),"path":a(4)})),
        "classify"=>{
            let mut r=classify(a(1).parse().unwrap_or(-1),a(2),a(3),decimal(a(4)).unwrap_or(0),a(5));
            if args.len()>=8{
                set(&mut r,"size_download",decimal(a(6)).unwrap_or(0));
                transfer(&mut r,decimal(a(7)).unwrap_or(0));
            }
            r
        }
        _=>return Err(invalid("Usage: autotune/probe <resolve host resolver|probe host ip [port-range] [path]|classify ...>")),
    };
    println!("{}", json_text(&output));
    Ok(0)
}

#[test]
fn probe_domains_match_user_input() {
    for (host, valid) in [
        ("example.i2p", true),
        ("xn--80aswg.xn--p1ai", true),
        ("example.123", false),
        ("example.c", false),
    ] {
        assert_eq!(valid_host(host), valid, "{host}");
    }
}
