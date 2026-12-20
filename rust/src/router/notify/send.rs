//! Send credentials and message bodies only via private files. A network
//! error may mean the selected proxy or local DNS path itself is down.
use super::*;
use cache::curl_quote as quote;
use generator::dns::host;
use std::net::{IpAddr, Ipv4Addr};

fn usable(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(addr) => {
            let range = env_or("SB_FAKEIP_INET4_RANGE", "198.18.0.0/15");
            let (base, bits) = range.split_once('/').unwrap_or((&range, "32"));
            let base = base
                .parse::<Ipv4Addr>()
                .unwrap_or(Ipv4Addr::new(198, 18, 0, 0));
            let bits = bits.parse::<u32>().ok().filter(|&n| n <= 32).unwrap_or(15);
            let mask = u32::MAX.checked_shl(32 - bits).unwrap_or_default();
            !addr.is_loopback()
                && addr.octets()[0] != 0
                && (addr.to_bits() & mask) != (base.to_bits() & mask)
        }
        IpAddr::V6(addr) => {
            !addr.is_loopback() && !addr.is_unspecified() && !addr.is_unique_local()
        }
    }
}
fn direct(c: &Config, url: &str) -> Option<String> {
    let name = host(url);
    if let Ok(ip) = name.parse() {
        return usable(ip).then(String::new);
    }
    if !(1..=253).contains(&name.len())
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    {
        return None;
    }
    let mut servers = Vec::new();
    for server in c.resolvers.split_whitespace().map(host) {
        if server.parse().is_ok_and(usable) && !servers.contains(&server) {
            servers.push(server)
        }
    }
    if servers.is_empty() {
        servers.push("77.88.8.8")
    }
    let line = cache::resolve_where(
        url,
        &servers.join(" "),
        cache::AnswerOrder::PreferV4,
        usable,
    )?;
    Some(format!("resolve = {}\n", quote(&line)))
}
fn fail(reason: &str, retry: bool) -> Value {
    json!({"status":"failed","reason":reason,"retry":retry})
}
fn classify(channel: &str, code: &str, body: &str) -> Value {
    if code.len() != 3 || !code.bytes().all(|c| c.is_ascii_digit()) {
        return fail("bad_response", false);
    }
    let code = decimal(code).unwrap_or_default();
    match code {
        200..=299 => json!({"status":"ok"}),
        401 | 404 if channel == "telegram" => fail("token_rejected", false),
        400 | 403 if channel == "telegram" => {
            let reason = if body.contains("chat not found") {
                "chat_not_found"
            } else if body.contains("blocked") || body.contains("kicked") {
                "bot_blocked"
            } else if body.contains("utf-8") {
                "bad_text"
            } else if code == 403 {
                "forbidden"
            } else {
                "bad_request"
            };
            fail(reason, false)
        }
        _ => fail(
            &format!("http_{code}"),
            code == 0 || code == 429 || code >= 500,
        ),
    }
}
fn request(channel: &str, lines: &str, headers: &[&str], proxy: Option<&str>) -> Result<Value> {
    let cfg = Temp::new()?;
    let response = Temp::new()?;
    checked_file(&cfg.0, lines)?;
    let mut curl = command(
        "curl",
        &[
            "-q",
            "-sS",
            "--globoff",
            "--proto",
            "=http,https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "7",
            "--max-time",
            "15",
            "--max-filesize",
            "65536",
            "-o",
            &response.0,
            "-w",
            "%{http_code}",
            "-K",
            &cfg.0,
        ],
    );
    if let Some(p) = proxy {
        curl.args(["-x", &format!("http://{p}")]);
    } else {
        curl.args(["--noproxy", "*"]);
    }
    for h in headers {
        curl.args(["-H", h]);
    }
    let Some(code) = capture(&mut curl) else {
        return Ok(fail("network", true));
    };
    let description = bounded_json(&response.0, 4096)
        .s("description")
        .to_ascii_lowercase();
    Ok(classify(channel, code.trim(), &description))
}
fn dispatch(c: &Config, channel: &str, msg: &Value) -> Result<Value> {
    let payload = Temp::new()?;
    let title = msg.s("title");
    let text = msg.s("text");
    let urgent = msg["urgent"] == true;
    let (url, mut lines, headers) = if channel == "telegram" {
        let url = env_or("PROKOP_NOTIFY_TELEGRAM_API", "https://api.telegram.org");
        checked_file(&payload.0, format!("{title}\n\n{text}"))?;
        let lines=format!("url = {}\ndata-urlencode = {}\ndata-urlencode = {}\ndata = \"disable_web_page_preview=true\"\n",
            quote(&format!("{url}/bot{}/sendMessage",c.token)),quote(&format!("chat_id={}",c.chat)),quote(&format!("text@{}",payload.0)));
        (url, lines, vec![])
    } else {
        let body = if c.plain {
            text
        } else {
            json_text(&json!({"title":title,"message":text,"priority":if urgent{8}else{5}}))
        };
        checked_file(&payload.0, body)?;
        let headers = if c.plain {
            vec![
                "Content-Type: text/plain; charset=utf-8",
                "Title: Prokop",
                if urgent {
                    "Priority: high"
                } else {
                    "Priority: default"
                },
            ]
        } else {
            vec!["Content-Type: application/json"]
        };
        (
            c.webhook.clone(),
            format!(
                "url = {}\ndata-binary = {}\n",
                quote(&c.webhook),
                quote(&format!("@{}", payload.0))
            ),
            headers,
        )
    };
    let mut result = request(channel, &lines, &headers, c.proxy.as_deref())?;
    let route = if result["reason"] == "network" {
        result = if let Some(line) = direct(c, &url) {
            lines.push_str(&line);
            request(channel, &lines, &headers, None)?
        } else {
            fail("dns", true)
        };
        "direct"
    } else if c.proxy.is_some() {
        "proxy"
    } else {
        "system"
    };
    result["route"] = route.into();
    Ok(result)
}
fn send(c: &Config, s: &mut Value, channel: &str, msg: &Value) -> Value {
    let r = dispatch(c, channel, msg).unwrap_or_else(|_| fail("local_error", true));
    s["last"][channel] = json!({"time":now().as_secs(),"status":r["status"],"reason":r["reason"],"route":r["route"]});
    r
}
pub(super) fn test(c: &Config, s: &mut Value) -> Value {
    let msg = json!({"title":messages::title(),"text":"✅ Тестовое уведомление. Если вы его видите, уведомления Prokop настроены.","urgent":false});
    let mut results = Vec::new();
    for channel in c.channels() {
        let r = send(c, s, channel, &msg);
        results.push(
            json!({"channel":channel,"status":r["status"],"reason":r["reason"],"route":r["route"]}),
        );
    }
    if results.iter().all(|v| v["status"] == "ok") {
        json!({"status":"ok","channels":results})
    } else {
        json!({"status":"failed","reason":"delivery_failed","channels":results})
    }
}
pub(super) fn deliver(c: &Config, s: &mut Value) {
    let start = std::time::Instant::now();
    let t = now().as_secs();
    let budget = number_env("PROKOP_NOTIFY_DELIVERY_BUDGET_SECONDS", 60);
    let channels = c.channels();
    let mut cut = Vec::new();
    let mut kept = Vec::new();
    for mut item in std::mem::take(array(&mut s["outbox"])) {
        let channel = item.s("channel");
        if !channels.contains(&channel.as_str()) {
            continue;
        }
        if t.saturating_sub(num(&item["created"])) > 1800 {
            log("warn", &format!("notification to {channel} expired"));
            continue;
        }
        if cut.contains(&channel) || start.elapsed().as_secs() >= budget {
            kept.push(item);
            continue;
        }
        let r = send(c, s, &channel, &item["message"]);
        if r["status"] == "ok" {
            continue;
        }
        if r["reason"] == "network" || r["reason"] == "dns" {
            cut.push(channel.clone())
        }
        if r["retry"] == true {
            item["attempts"] = num(&item["attempts"]).saturating_add(1).into();
            kept.push(item)
        } else {
            log(
                "warn",
                &format!("notification to {channel} refused ({})", r.s("reason")),
            )
        }
    }
    if kept.len() > 20 {
        log(
            "warn",
            "notification retry queue full, dropping oldest entries",
        );
        kept.drain(..kept.len() - 20);
    }
    s["outbox"] = Value::Array(kept);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_route_rejects_local_and_fakeip_including_mapped() {
        for ip in [
            "127.0.0.1",
            "0.0.0.0",
            "198.19.255.254",
            "::ffff:198.18.0.1",
            "::1",
            "fd01::23",
        ] {
            assert!(!usable(ip.parse().unwrap()), "{ip}");
        }
        assert!(usable("192.168.1.1".parse().unwrap()));
    }
}
