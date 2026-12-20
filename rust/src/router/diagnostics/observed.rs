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
pub(super) fn request(router: &Router, host: &str, ip: &str, quic: bool) -> Value {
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
    let child=command("curl",&["-q","--globoff","--max-time","5","--head","--silent","--local-port",&port,"--resolve",&format!("{host}:443:{address}"),
        "-o","/dev/null","-w","%{local_ip}|%{local_port}|%{remote_ip}|%{time_connect}|%{time_appconnect}|%{http_code}|%{http_version}|%{time_total}",
        if quic{"--http3-only"}else{"--http1.1"},&format!("https://{host}/")]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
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
    let status = if matches!(exit, 2 | 4 | 48 | 127) {
        "unavailable"
    } else if exit == 0 && (!quic || arg(&fields, 6) == "3") {
        "ok"
    } else {
        "failed"
    };
    let timed = |i| arg(&fields, i).parse::<f64>().is_ok_and(|v| v > 0.);
    json!({"at":at,"status":status,"curl_exit":exit,"address":fields.get(2),"tcp":(!quic).then(||timed(3)),"tls":timed(4),
        "http":fields.get(5),"version":fields.get(6),"seconds":fields.get(7),"chains":chains,"provenance":if chains.is_some(){"observed"}else{"unknown"}})
}

#[cfg(test)]
mod tests {
    use super::*;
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
