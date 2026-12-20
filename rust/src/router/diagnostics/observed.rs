use super::*;
fn snapshot(router: &Router) -> Option<Vec<Value>> {
    let raw = capture(&mut router.subcommand(
        "diagnostics/runtime",
        &["clash-api", "get_connections"],
        router.installed(),
    ))?;
    let mut data = parsed(&raw);
    data.get_mut("connections")?
        .as_array_mut()
        .map(std::mem::take)
}
fn correlate(
    before: &[Value],
    during: &[Value],
    host: &str,
    ip: &str,
    network: &str,
    port: &str,
    fields: &[&str],
) -> Option<Value> {
    let local = arg(fields, 0);
    if local.is_empty() || ip != arg(fields, 2) || port != arg(fields, 1) {
        return None;
    }
    let mut hit = None;
    for item in during {
        let m = &item["metadata"];
        if m["sourceIP"] != local
            || m.s("sourcePort") != port
            || !m.s("network").eq_ignore_ascii_case(network)
            || m.s("destinationPort") != "443"
        {
            continue;
        }
        let id = &item["id"];
        if hit.is_some()
            || id.as_str().is_none_or(str::is_empty)
            || before.iter().any(|e| e["id"] == *id)
            || !m.s("host").eq_ignore_ascii_case(host)
            || !m.s("destinationIP").is_empty() && m["destinationIP"] != ip
            || item.items("chains").is_empty()
        {
            return None;
        }
        hit = Some(item["chains"].clone())
    }
    hit
}
pub(super) fn resolve(host: &str) -> Option<String> {
    for kind in ["A", "AAAA"] {
        let raw = output("dig", &["+short", "+time=2", "+tries=1", host, kind]);
        if let Some(ip) = raw
            .lines()
            .map(str::trim)
            .find(|s| s.parse::<std::net::IpAddr>().is_ok())
        {
            return Some(ip.into());
        }
    }
    None
}

pub(super) struct Request {
    pub path: &'static str,
    // A body is fetched only for a bounded GET. All other requests use HEAD.
    pub max_bytes: Option<u32>,
    pub expect: &'static [u16],
}

pub(super) const ROOT: Request = Request {
    path: "/",
    max_bytes: None,
    expect: &[],
};

fn failure_stage(exit: i32, tcp: Option<bool>, tls: bool) -> &'static str {
    match exit {
        6 => "dns_failed",
        7 => "connect_failed",
        28 if tcp == Some(false) => "tcp_timeout",
        28 if !tls => "tls_timeout",
        28 => "http_timeout",
        35 | 51 | 53 | 54 | 58 | 59 | 60 | 64 | 66 | 77 | 80 | 83 | 90 | 91 => "tls_failed",
        52 | 56 => "no_response",
        _ => "failed",
    }
}

pub(super) fn request(
    router: &Router,
    host: &str,
    ip: &str,
    quic: bool,
    request: &Request,
) -> Value {
    if quic && !output("curl", &["-q", "-V"]).contains("HTTP3") {
        return json!({"status":"unavailable"});
    }
    let previous = snapshot(router);
    let port = (42000 + now().subsec_nanos() % 18000).to_string();
    let address = if ip.contains(':') {
        format!("[{ip}]")
    } else {
        ip.into()
    };
    let at = now().as_secs();
    let mut curl = command("curl", &["-q", "--globoff", "--max-time", "5", "--silent"]);
    if let Some(limit) = request.max_bytes {
        curl.arg("--max-filesize").arg(limit.to_string());
    } else {
        curl.arg("--head");
    }
    let child = curl.args(["--local-port",&port,"--resolve",&format!("{host}:443:{address}"),
        "-o","/dev/null","-w","%{local_ip}|%{local_port}|%{remote_ip}|%{time_connect}|%{time_appconnect}|%{http_code}|%{http_version}|%{time_total}",
        if quic{"--http3-only"}else{"--http1.1"},&format!("https://{host}{}",request.path)])
        .stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let Ok(child) = child else {
        return json!({"status":"unavailable"});
    };
    std::thread::sleep(std::time::Duration::from_millis(45));
    let during = snapshot(router);
    let Ok(out) = child.wait_with_output() else {
        return json!({"status":"unavailable"});
    };
    let exit = out.status.code().unwrap_or(1);
    let text = String::from_utf8_lossy(&out.stdout);
    let fields = text.split('|').collect::<Vec<_>>();
    let chains = previous.zip(during).and_then(|(p, d)| {
        correlate(
            &p,
            &d,
            host,
            ip,
            if quic { "udp" } else { "tcp" },
            &port,
            &fields,
        )
    });
    let mut result = response(&fields, exit, quic, request.expect);
    result["at"] = at.into();
    result["provenance"] = if chains.is_some() {
        "observed"
    } else {
        "unknown"
    }
    .into();
    result["chains"] = chains.unwrap_or_default();
    result
}

fn response(fields: &[&str], exit: i32, quic: bool, expect: &[u16]) -> Value {
    let timed = |i| arg(fields, i).parse::<f64>().is_ok_and(|v| v > 0.);
    let tcp = (!quic).then(|| timed(3));
    let tls = timed(4);
    let http = arg(fields, 5).parse::<u16>().ok().filter(|v| *v > 0);
    // curl may stop a large GET after the status line has already arrived.
    let answered = exit == 0 || (exit == 63 && http.is_some());
    let status = if matches!(exit, 2 | 4 | 48 | 127) {
        "unavailable"
    } else if answered && (!quic || arg(fields, 6) == "3") {
        "ok"
    } else {
        "failed"
    };
    let mut result = json!({"status":status,"curl_exit":exit,"address":fields.get(2),"tcp":tcp,"tls":tls,
        "http":fields.get(5),"version":fields.get(6),"seconds":fields.get(7)});
    if status == "failed" {
        result["failure"] = if answered {
            "not_http3"
        } else {
            failure_stage(exit, tcp, tls)
        }
        .into();
    }
    if !expect.is_empty() {
        result["match"] = match http {
            Some(code) if status == "ok" => if expect.contains(&code) {
                "expected"
            } else {
                "unexpected"
            }
            .into(),
            _ => Value::Null,
        };
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classify_transport_and_http_separately() {
        let answer = |exit, quic, tcp, tls, code, version| {
            response(&["", "", "", tcp, tls, code, version], exit, quic, &[401])
        };
        for (exit, quic, tcp, tls, reason) in [
            (6, false, "0", "0", "dns_failed"),
            (7, false, "0", "0", "connect_failed"),
            (28, false, "0", "0", "tcp_timeout"),
            (28, false, "1", "0", "tls_timeout"),
            (28, true, "0", "0", "tls_timeout"),
            (28, true, "0", "1", "http_timeout"),
            (60, false, "1", "0", "tls_failed"),
            (56, false, "1", "1", "no_response"),
            (63, false, "1", "1", "failed"),
        ] {
            let result = answer(exit, quic, tcp, tls, "000", "0");
            assert_eq!(result["failure"], reason);
            assert_eq!(result["match"], Value::Null);
        }
        let limited = answer(63, false, "1", "1", "401", "1.1");
        assert_eq!(limited["match"], "expected");
        assert!(limited.get("failure").is_none());
        assert_eq!(
            answer(0, true, "0", "1", "401", "2")["failure"],
            "not_http3"
        );
        let quic = answer(0, true, "0", "1", "403", "3");
        assert_eq!(quic["match"], "unexpected");
        assert_eq!(quic["tcp"], Value::Null);
        assert!(response(&[], 127, false, &[]).get("match").is_none());
    }

    #[test]
    fn connection_requires_a_unique_new_flow() {
        let row = json!({"id":"a","metadata":{"sourceIP":"192.0.2.3","sourcePort":"45321","destinationPort":443,"network":"tcp","host":"EXAMPLE.ORG"},"chains":["vpn"]});
        let rows = [row.clone(), row];
        let check = |n: usize, m: usize| {
            correlate(
                &rows[..n],
                &rows[..m],
                "example.org",
                "198.18.1.2",
                "tcp",
                "45321",
                &["192.0.2.3", "45321", "198.18.1.2"],
            )
        };
        assert_eq!(check(0, 1), Some(json!(["vpn"])));
        assert_eq!(check(1, 1), None);
        assert_eq!(check(0, 2), None);
    }
}
