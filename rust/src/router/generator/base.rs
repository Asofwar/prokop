use super::*;
use dns::{BOOT, FAKE, MAIN};

pub(super) fn base(
    settings: &Value,
    address: &str,
    mwan: bool,
    source_dns: bool,
    modern: bool,
    sections: &[Value],
) -> Result<Value> {
    let health = dns::Dns::new(settings)?;
    let mut servers = health.servers;
    let ttl = settings.number("dns_rewrite_ttl", 60);
    let devices = settings.on("alice_mode_enabled") || settings.on("gaming_enabled");
    let mut dns_rules = vec![];
    let mut privacy = vec![];
    for section in sections {
        let names = section["__inputs"].items("privacy");
        if names.is_empty() {
            continue;
        }
        if section["action"] != "block" {
            dns_rules.push(json!({"action":"route","domain_suffix":names,"query_type":["A","AAAA"],"server":FAKE,"rewrite_ttl":ttl}));
            privacy.push(
                json!({"action":"reject","inbound":TPROXY,"domain_suffix":names,"network":"udp"}),
            );
            privacy.push(json!({"action":"route","inbound":TPROXY,"domain_suffix":names,"outbound":out_tag(&section.s(".name"))}));
        } else {
            privacy.push(json!({"action":"reject","inbound":TPROXY,"domain_suffix":names}));
        }
        dns_rules.push(json!({"action":"reject","domain_suffix":names}));
    }
    dns_rules.extend(health.rules);
    if devices {
        dns_rules.push(
            json!({"action":"route","inbound":"devices-dns-in","server":MAIN,"rewrite_ttl":ttl}),
        );
    }
    dns_rules.extend([
        json!({"action":"reject","query_type":"HTTPS"}),
        json!({"action":"reject","domain_suffix":"use-application-dns.net"}),
        json!({"action":"route","server":FAKE,"query_type":["A","AAAA"],"rewrite_ttl":ttl,"domain":["fakeip.podkop.fyi","ip.podkop.fyi"]}),
    ]);
    servers.push(
        json!({"type":"fakeip","tag":FAKE,"inet4_range":"198.18.0.0/15","inet6_range":"fc00::/18"}),
    );
    let low = settings.s("tproxy_low_memory") == "1";
    let tproxy = |name: &str, listen: &str| {
        let mut v = json!({"type":"tproxy","tag":name,"listen":listen,"listen_port":1602,"tcp_fast_open":!low,"udp_fragment":true});
        if low {
            set(&mut v, "tcp_keep_alive", "30s");
            set(&mut v, "tcp_keep_alive_interval", "15s");
            set(&mut v, "udp_timeout", "60s");
            if modern {
                set(&mut v, "udp_nat_max", 2048);
            }
        }
        v
    };
    let ipv6 = ipv6_available();
    let mut inbound = vec![tproxy(TPROXY[0], "0.0.0.0")];
    if ipv6 {
        inbound.push(tproxy(TPROXY[1], "::1"));
    }
    inbound.push(json!({"type":"direct","tag":"dns-in","listen":dns_address(),"listen_port":53}));
    let mut intercept = vec!["dns-in".to_string()];
    if source_dns {
        inbound
            .push(json!({"type":"direct","tag":"source-dns-in","listen":"::","listen_port":1603}));
        intercept.push("source-dns-in".into());
    }
    intercept.extend(health.sniff);
    if devices {
        inbound.push(json!({"type":"direct","tag":"devices-dns-in","listen":if ipv6 {"::"}else{"0.0.0.0"},"listen_port":1604}));
        intercept.push("devices-dns-in".into());
    }
    // Read the first UDP packet before hijack-dns installs its handler.
    // Otherwise a new relay flow can lose the query during that handoff.
    if sections.iter().any(|s| s["dns_mode"] == "native") {
        intercept.push("native-resolver".into());
    }
    inbound.extend(health.inbounds);
    let mut sniff = TPROXY.map(String::from).to_vec();
    sniff.extend_from_slice(&intercept);
    let mut routes = vec![
        json!({"action":"sniff","inbound":sniff}),
        json!({"action":"hijack-dns","inbound":intercept}),
        json!({"action":"hijack-dns","port":53}),
        json!({"action":"hijack-dns","protocol":"dns"}),
    ];
    routes.extend(privacy);
    if settings.on("gaming_enabled") {
        routes.push(json!({"action":"route","inbound":TPROXY,"network":"tcp","source_ip_cidr":settings.list("gaming_ips"),"outbound":out_tag(&settings.s("gaming_section"))}));
    }
    if settings.flag("disable_quic", true) {
        routes.push(json!({"action":"reject","inbound":TPROXY,"protocol":"quic"}));
    }
    if settings.on("exclude_bittorrent") {
        routes.push(json!({"action":"route","inbound":TPROXY,"protocol":"bittorrent","outbound":"direct-out"}));
    }
    let interface = if settings.on("enable_output_network_interface") {
        settings.s("output_network_interface")
    } else {
        String::new()
    };
    let resolver = if settings.on("dns_detour_enabled") {
        BOOT
    } else {
        MAIN
    };
    let mut route = json!({"rules":routes,"rule_set":[],"final":"direct-out","auto_detect_interface":interface.is_empty()&&!mwan,"default_domain_resolver":resolver,"default_mark":134217728});
    if !interface.is_empty() {
        set(&mut route, "default_interface", interface);
    }
    let mut dns = json!({"servers":servers,"rules":dns_rules,"final":MAIN,"strategy":settings.opt("dns_strategy","prefer_ipv4")});
    if !modern {
        set(&mut dns, "independent_cache", true);
    }
    let subnet = settings.s("dns_client_subnet");
    if !subnet.trim().is_empty() {
        set(&mut dns, "client_subnet", subnet.trim());
    }
    let ui = settings.on("enable_yacd");
    let controller = if ui && settings.on("enable_yacd_wan_access") {
        "0.0.0.0"
    } else if address.is_empty() {
        "127.0.0.1"
    } else {
        address
    };
    let mut clash = json!({"external_controller":format!("{controller}:9090")});
    if ui {
        set(&mut clash, "external_ui", "ui");
    }
    let secret = settings.s("yacd_secret_key");
    if !secret.trim().is_empty() {
        set(&mut clash, "secret", secret.trim());
    }
    Ok(json!({
        "log":{"disabled":false,"level":settings.opt("log_level","warn"),"timestamp":false},
        "dns":dns,"ntp":{},"certificate":{},"endpoints":[],"inbounds":inbound,
        "outbounds":[{"type":"direct","tag":"direct-out"},{"type":"direct","tag":"bypass-out"}],
        "route":route,"services":[],
        "experimental":{"cache_file":{"enabled":true,"path":settings.opt("cache_path","/tmp/sing-box/cache.db"),"store_fakeip":true},"clash_api":clash}
    }))
}

pub(super) fn http_clients(config: &mut Value) {
    let mut clients = vec![json!({"tag":"direct-http"})];
    let mut tags = HashMap::new();
    for rule in array(&mut config["route"]["rule_set"]) {
        let detour = rule.s("download_detour");
        remove(rule, "download_detour");
        if detour.is_empty() {
            continue;
        }
        let name = tags.entry(detour.clone()).or_insert_with(|| {
            let mut tag = format!("{detour}-http");
            let mut n = 1;
            while clients.iter().any(|v| v["tag"] == tag) {
                tag = format!("{detour}-http-{n}");
                n += 1
            }
            clients.push(json!({"tag":tag,"detour":detour}));
            tag
        });
        set(rule, "http_client", name.as_str());
    }
    config["http_clients"] = clients.into();
    set(&mut config["route"], "default_http_client", "direct-http");
}
