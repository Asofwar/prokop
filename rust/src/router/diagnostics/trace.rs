use super::*;
use routing::{config as uci_file, Resolver, Target};
use std::net::IpAddr;
fn valid(name: &str) -> bool {
    connectivity::valid_domain(name)
        && name
            .rsplit('.')
            .next()
            .is_some_and(|label| label.len() >= 2 && label.bytes().any(|c| c.is_ascii_alphabetic()))
}
fn dns(name: &str) -> String {
    for kind in ["A", "AAAA"] {
        let raw = output("dig", &["+short", "+time=2", "+tries=1", name, kind]);
        if !raw.is_empty() {
            return raw;
        }
    }
    String::new()
}
fn device(s: &str) -> Option<&str> {
    let mut words = s.split_whitespace();
    words.find(|w| *w == "dev")?;
    let name = words.next()?;
    (name.len() <= 32
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.:-".contains(&c)))
    .then_some(name)
}
fn configured(router: &Router, t: &Target) -> Value {
    let mut result = json!({"rule":{"value":null,"provenance":"unknown","reason":"config_unavailable","status":"unavailable"},
        "action":{"value":null,"provenance":"unknown"},"outbound":{"value":null,"provenance":"unknown"},"dpi":{"value":null,"provenance":"unknown"}});
    let Ok(text) = fs::read_to_string(env_or(
        "PROKOP_CONFIG",
        &format!("/etc/config/{}", uci::package()),
    )) else {
        return result;
    };
    let sections = uci_file::parse(&text);
    let Ok(catalog) = autotune::catalog::Catalog::load(router) else {
        return result;
    };
    let mut resolver = Resolver::default();
    resolver.limit(number_env("PROKOP_RULESET_MATCH_BUDGET", 6).max(1));
    let r = resolver.resolve(&uci_file::singbox(&sections), &sections, t, &catalog);
    if r["status"] != "decided" {
        result["rule"]["reason"] = r["reason"].clone();
        result["rule"]["status"] = r["status"].clone();
        return result;
    }
    let kind = r.s("kind");
    result["outbound"] = json!({"value":r["outbound"],"provenance":"simulated"});
    result["action"] =
        json!({"value":if kind=="outbound"{&r["kind"]}else{&r["action"]},"provenance":"simulated"});
    if kind == "rule" {
        result["rule"] =
            json!({"value":r["label"],"section":r["section"],"provenance":"simulated"});
        let dpi = &r["dpi"];
        if dpi.is_object() {
            result["dpi"] = json!({"value":dpi["provider"],"strategy":dpi["strategy"],"strategy_custom":dpi["custom"],"provenance":"configured"})
        }
    } else {
        let reason = match kind.as_str() {
            "direct" => "no_rule_matched",
            "outbound" => "outbound_without_rule",
            other => other,
        };
        result["rule"] = json!({"value":null,"provenance":"simulated","reason":reason})
    }
    result
}
pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let mode = arg(args, 0);
    let name = arg(args, 1);
    let source = arg(args, 2);
    let (proto, port) = if mode == "probe" {
        if !valid(name) {
            println!(r#"{{"error":"invalid_domain"}}"#);
            return Ok(1);
        }
        ("TCP", "443")
    } else {
        (arg(args, 3), arg(args, 4))
    };
    let literal = name.parse::<IpAddr>().is_ok();
    if !literal && !valid(name)
        || !source.is_empty() && source.parse::<IpAddr>().is_err()
        || !matches!(proto, "TCP" | "UDP")
        || !port.is_empty()
            && (port.len() > 5 || !decimal(port).is_some_and(|p| (1..=65535).contains(&p)))
    {
        println!(r#"{{"error":"invalid_input"}}"#);
        return Ok(1);
    }
    let resolved = if literal {
        name.into()
    } else if mode == "fixture" {
        arg(args, 5).into()
    } else {
        dns(name)
    };
    let ip = resolved
        .lines()
        .map(str::trim)
        .find(|s| s.parse::<IpAddr>().is_ok())
        .unwrap_or_default();
    let iface = if ip.is_empty() {
        String::new()
    } else if mode == "fixture" {
        arg(args, 6).into()
    } else {
        output(
            "ip",
            &[
                if ip.contains(':') { "-6" } else { "-4" },
                "route",
                "get",
                ip,
            ],
        )
    };
    let dev = device(&iface);
    let mut t = Target::tls(if literal { "" } else { name }, ip);
    t.network = proto.to_ascii_lowercase();
    t.port = decimal(port).unwrap_or(443);
    t.source = source.into();
    let mut r = configured(router, &t);
    r["target"] = json!({"value":name,"source":source,"source_applied":!source.is_empty(),"protocol":proto,"port":port,"provenance":"simulated"});
    r["dns"] = json!({"address":(!ip.is_empty()).then_some(ip),"provenance":if ip.is_empty(){"unknown"}else if literal{"simulated"}else{"observed"}});
    r["interface"] = json!({"value":dev,"provenance":if dev.is_some(){"observed"}else{"unknown"},"context":"router"});
    r["runtime"] = json!({"value":null,"provenance":"unknown"});
    if mode == "probe" {
        if ip.is_empty() {
            r["error"] = "dns_failed".into()
        } else {
            r["dns"]["kind"] = if t.fakeip { "FakeIP" } else { "IP" }.into();
            r["https"] = observed::request(router, name, ip, false);
            r["quic"] = observed::request(router, name, ip, true);
        }
    }
    println!("{}", json_text(&r));
    Ok(u8::from(!r["error"].is_null()))
}
