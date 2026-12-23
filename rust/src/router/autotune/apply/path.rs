use super::*;
fn failed_path(reason: &str) -> Value {
    json!({"ok":false,"reason":reason,"chains":null})
}
fn endpoint(s: &str) -> Option<String> {
    let (host, port) = s.rsplit_once(':')?;
    let port = decimal(port).filter(|p| (1..=65535).contains(p))?;
    let host = match host {
        "" | "0.0.0.0" | "::" | "[::]" => "127.0.0.1".into(),
        s if s
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)) =>
        {
            s.into()
        }
        s => format!(
            "[{}]",
            s.trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::Ipv6Addr>()
                .ok()?
        ),
    };
    Some(format!("http://{host}:{port}/connections"))
}
impl Apply<'_> {
    pub(super) fn path(&self, host: &str) -> Value {
        if !probe::valid_host(host) {
            return error("invalid_host");
        }
        let dns = probe::production_dns(host);
        let seen = if dns.on("fakeip") {
            self.path_probe(host, &singbox(&current_config()))
        } else {
            failed_path("target_not_fakeip_routed")
        };
        json!({"status":if seen.on("ok"){"observed"}else{"failed"},"host":host,"production_dns":plan::dns_status(&dns),
          "chains":seen["chains"],"network":seen["network"],"reason":seen["reason"]})
    }
    pub(super) fn path_probe(&self, host: &str, config: &Value) -> Value {
        if !probe::valid_host(host) {
            return failed_path("invalid_host");
        }
        let ctl = &config["experimental"]["clash_api"];
        let Some(url) = endpoint(&ctl.s("external_controller")) else {
            return failed_path("clash_api_unavailable");
        };
        let curl = env_or("PROKOP_AUTOTUNE_CURL", "curl");
        let mut requests = command(
            &curl,
            &[
                "-q",
                "-s",
                "--noproxy",
                "*",
                "--connect-timeout",
                "2",
                "--max-time",
                "3",
            ],
        );
        let secret = ctl.s("secret");
        let _header = if !secret.is_empty() {
            if secret.contains(['\r', '\n', '\0']) {
                return failed_path("clash_api_unavailable");
            }
            let Some(header) = plan::temporary("hdr", &format!("Authorization: Bearer {secret}\n"))
            else {
                return failed_path("clash_api_unavailable");
            };
            requests.arg("-H").arg(format!("@{}", header.0));
            Some(header)
        } else {
            None
        };
        requests.arg(url);
        let base = 45000 + std::process::id() % 900;
        for attempt in 0..3 {
            let port = base + attempt * 1000;
            let mut hold = detached(
                &curl,
                &[
                    "-q",
                    "-s",
                    "-o",
                    "/dev/null",
                    "--noproxy",
                    "*",
                    "--ipv4",
                    "--local-port",
                    &port.to_string(),
                    "--connect-timeout",
                    "4",
                    "--max-time",
                    "5",
                    &format!("ftp://{host}:443/"),
                ],
            );
            let Ok(mut child) = hold.spawn() else {
                continue;
            };
            let result = self.poll(&mut requests, port, host);
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = child.kill();
                let _ = child.wait();
            }
            if let Some(v) = result {
                return v;
            }
        }
        failed_path("connection_not_seen")
    }
    fn poll(&self, requests: &mut Command, port: u32, host: &str) -> Option<Value> {
        let mut polled = false;
        for _ in 0..4 {
            if self.interrupt.stopped() {
                return Some(
                    json!({"ok":false,"reason":"interrupted","chains":null,"interrupted":true}),
                );
            }
            pause();
            let response = tool(requests);
            if !response["connections"].is_array() {
                continue;
            }
            polled = true;
            for c in response.items("connections") {
                let md = &c["metadata"];
                if md.number("sourcePort", 0) == i64::from(port)
                    && md.s("host").eq_ignore_ascii_case(host)
                {
                    return Some(
                        json!({"ok":true,"reason":null,"port":port,"chains":c.items("chains"),"network":md["network"],
                       "rule":c.s("rule").chars().take(160).collect::<String>()}),
                    );
                }
            }
        }
        (!polled).then(|| failed_path("clash_api_unreachable"))
    }
}
