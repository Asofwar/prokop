//! CLI and report formatting share the same field filters and pure
//! parsers, without sending data through a second interpreter.
use super::*;
mod keys;
pub(super) mod mask;
pub(super) mod render;
pub(in crate::router) use crate::links::share::encode;
pub(super) fn endpoints(data: &str, octets: &str, peers: bool) -> Vec<String> {
    let mut result = vec![];
    for line in data.lines() {
        let value = line
            .split('=')
            .nth(1)
            .unwrap_or_default()
            .replace(['\'', '"', ' '], "");
        if peers {
            if line.contains("wireguard_") && value == "1" {
                if let Some((key, _)) = line.split_once(".route_allowed_ips=") {
                    if !key.is_empty() {
                        result.push(key.into())
                    }
                }
            }
        } else if line.contains("endpoint_host") && !value.is_empty() {
            if value == "engage.cloudflareclient.com" {
                result.push(format!("engage\t{value}"))
            } else {
                let prefix = value.split('.').take(2).collect::<Vec<_>>().join(".");
                if octets.split_whitespace().any(|s| s == prefix) {
                    result.push(format!("prefix\t{value}"))
                }
            }
        }
    }
    result
}
pub(super) fn marks<'a>(data: &'a str, table: &str) -> Vec<&'a str> {
    let mut own = false;
    let mut result = Vec::new();
    for line in data.lines() {
        if line.starts_with("table ") || line.starts_with("table\t") {
            if let Some(name) = line.split_whitespace().nth(2) {
                own = name == table || name.starts_with("Prokop")
            }
        } else if !own && (line.contains("mark set") || line.contains("meta mark")) {
            result.push(line)
        }
    }
    result
}
pub(super) fn counters(data: &str, mark: bool) -> (bool, bool) {
    let mut exists = false;
    for line in data
        .lines()
        .filter(|s| s.contains("counter") && (!mark || s.contains("mark set")))
    {
        exists = true;
        if !line.contains("packets 0 bytes 0") {
            return (true, true);
        }
    }
    (exists, false)
}
pub(super) fn chains(data: &str, names: &[&str]) {
    for chain in names {
        let needle = format!("chain {chain} {{");
        let mut inside = false;
        for line in data.lines() {
            inside |= line.contains(&needle);
            if !inside {
                continue;
            }
            if !line.contains("elements")
                && !line
                    .trim_start()
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_digit)
            {
                println!("{line}")
            }
            if line.contains('}') {
                inside = false
            }
        }
    }
}
pub(super) fn set_size(v: &Value) -> usize {
    v.items("nftables")
        .iter()
        .find(|item| item["set"].is_object())
        .map_or(0, |item| item["set"].items("elem").len())
}
pub(super) fn retryable(data: &str) -> bool {
    data.starts_with("<html") || data.contains("403 Forbidden")
}
pub(super) fn proxy_config(mut data: Value, cache: &str) -> Value {
    if !data.is_object() {
        data = json!({})
    }
    data["inbounds"] = json!([]);
    data["services"] = json!([]);
    if data["experimental"].is_object() {
        if data["experimental"]["cache_file"].is_object() {
            data["experimental"]["cache_file"]["path"] = cache.into()
        }
        remove(&mut data["experimental"], "clash_api")
    }
    data
}
pub(super) fn outbound<'a>(config: &'a Value, domain: &str) -> Option<&'a str> {
    config["route"]
        .items("rules")
        .iter()
        .find(|r| r.items("domain").iter().any(|s| s == domain))
        .map(|r| r["outbound"].as_str().unwrap_or_default())
}
pub(super) fn clash_result(mode: &str, key: &str, proxy: &str, raw: &str) -> Value {
    let (body, status) = raw.rsplit_once('\n').unwrap_or(("", raw));
    let code = decimal(status.trim()).unwrap_or_default();
    let error =
        |kind: &str, message: String| json!({"success":false,"error":kind,"message":message});
    match (mode, code) {
        ("clash-set-group-proxy-result", 204) => json!({"success":true,"group":key,"proxy":proxy}),
        ("clash-set-group-proxy-result", 404) => {
            error("group_not_found", format!("{key} does not exist"))
        }
        ("clash-set-group-proxy-result", 400) if body.contains("not found") => error(
            "proxy_not_found",
            format!("{proxy} not found in group {key}"),
        ),
        ("clash-set-group-proxy-result", 400) => error("bad_request", "Invalid request".into()),
        ("clash-close-connection-result", 200 | 204) => json!({"success":true,"connection_id":key}),
        ("clash-close-connection-result", 404) => {
            json!({"success":false,"error":"connection_not_found","message":format!("{key} does not exist"),"connection_id":key})
        }
        ("clash-close-all-connections-result", 200 | 204) => json!({"success":true}),
        _ => {
            let msg = parsed(body)["message"]
                .as_str()
                .filter(|m| !m.is_empty())
                .map_or_else(
                    || format!("The Clash API answered with HTTP status {code}"),
                    String::from,
                );
            let mut answer = error("clash_api_error", msg);
            answer["http_code"] = code.into();
            if !body.is_empty() {
                answer["body"] = body.into()
            }
            answer
        }
    }
}
pub(in crate::router) fn action(_: &Router, args: &[&str]) -> Result<u8> {
    let mode = arg(args, 0);
    let (a, b) = (arg(args, 1), arg(args, 2));
    match mode {
        "url-encode" => println!("{}", encode(a)),
        "proxy-response-ip-mask" => print!("{}", mask::response(&input()).ok_or_else(failed)?),
        "proxy-response-is-retryable-error" => return Ok(u8::from(!retryable(&input()))),
        "stdin-contains" => return Ok(u8::from(!input().contains(a))),
        "network-endpoint-host-warnings" | "network-wireguard-route-allowed-peers" => {
            for line in endpoints(&input(), a, mode.ends_with("peers")) {
                println!("{line}")
            }
        }
        "wan-config-masked" | "prokop-config-masked" | "dhcp-dnsmasq-config" => {
            print!("{}", mask::config(&fs::read_to_string(a)?, mode)?)
        }
        "mask-dns-server" => println!("{}", mask::dns(a)),
        "mask-sing-box-config" => {
            let mut data = read_json(a);
            mask::sing_box(&mut data);
            println!("{}", json_text(&data))
        }
        "prepare-check-proxy-config" => private_json(b, &proxy_config(read_json(a), arg(args, 3)))?,
        "check-proxy-outbound-tag" => {
            if let Some(tag) = outbound(&read_json(a), b) {
                println!("{tag}")
            }
        }
        "nft-set-element-count" => println!("{}", set_size(&input_json())),
        "nft-ruleset-other-mark-lines" => {
            for line in marks(&input(), a) {
                println!("{line}")
            }
        }
        "nft-chain-config-blocks" => chains(&input(), &args[1..]),
        "nft-chain-counter-status" => {
            let (found, busy) = counters(&input(), a == "mark-set");
            println!("{} {}", u8::from(found), u8::from(busy))
        }
        "prokop-logs" => return Ok(render::logs(&input(), None, 500)),
        "matching-log-tail" => {
            return Ok(render::logs(
                &input(),
                Some(a),
                b.parse::<usize>().ok().filter(|&n| n > 0).unwrap_or(100),
            ))
        }
        "clash-set-group-proxy-payload" => println!("{}", json_text(&json!({"name":a}))),
        "clash-set-group-proxy-result"
        | "clash-close-connection-result"
        | "clash-close-all-connections-result" => {
            let v = clash_result(mode, a, b, &input());
            println!("{}", json_text(&v));
            return Ok(u8::from(v["success"] != true));
        }
        _ if mode.starts_with("global-") => return Ok(render::global(mode, &input_json(), a)),
        _ => return Ok(1),
    };
    Ok(0)
}
