use super::*;
use generator::dns::{host, mtls_config, port};
use std::{cell::OnceCell, collections::HashSet, net::IpAddr};

fn device_policy(settings: &Value, sections: &[Value]) -> Check {
    let valid = |s: &str| s.trim() == s && network::Network::parse(s).is_some();
    if settings.on("gaming_enabled") {
        if settings.on("alice_mode_enabled") {
            return Err("Gaming and global device policy must be used separately. Aborted.".into());
        }
        let addresses = settings.list("gaming_ips");
        if addresses.is_empty() {
            return Err("Gaming profile requires device IP addresses. Aborted.".into());
        }
        if addresses.iter().any(|ip| !valid(ip)) {
            return Err("Invalid gaming device IP. Aborted.".into());
        }
        let target = settings.s("gaming_section");
        let mut found = false;
        for s in sections.iter().filter(|s| s.flag("enabled", true)) {
            if s.on("kill_switch") {
                return Err(
                    "Gaming UDP bypass cannot be combined with a section kill-switch. Aborted."
                        .into(),
                );
            }
            found |= s.s(".name") == target && connection(&s.s("action"));
        }
        if !found {
            return Err("Gaming profile requires an enabled connection section. Aborted.".into());
        }
    }
    let devices = &settings["__alice"];
    if !devices.on("enabled") {
        return Ok(());
    }
    if !matches!(
        settings.opt("alice_list_mode", "allow").as_str(),
        "allow" | "deny"
    ) {
        return Err("Invalid device policy mode. Aborted.".into());
    }
    if devices.list("ips").iter().any(|ip| !valid(ip)) {
        return Err("Invalid device IP or subnet. Aborted.".into());
    }
    for mac in devices.list("macs") {
        if mac.len() != 17
            || !mac.split(':').all(|p| {
                p.len() == 2
                    && p.bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            })
        {
            return Err("Invalid device MAC address. Aborted.".into());
        }
    }
    for iface in devices.list("interfaces") {
        let base = iface.strip_suffix('*').unwrap_or(&iface);
        if base.is_empty()
            || !base
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.@-".contains(&b))
        {
            return Err("Invalid device interface. Aborted.".into());
        }
    }
    if sections.iter().any(|s| s.on("kill_switch")) {
        return Err("Global device bypass cannot be enabled together with section kill-switch; use section device filters. Aborted.".into());
    }
    Ok(())
}

fn server(raw: &str) -> bool {
    let v = raw.trim_ascii();
    if v.is_empty()
        || v.contains([' ', '\t', '\r', '\n', '@'])
        || !(1..=65535).contains(&port(v, 53))
    {
        return false;
    }
    let h = host(v);
    crate::ip::list_family(h).is_some()
        || h.len() <= 253
            && h.contains('.')
            && !h.starts_with('.')
            && !h.ends_with('.')
            && !h.contains(['/', ':', '[', ']'])
}
fn addresses() -> HashSet<IpAddr> {
    let mut result = HashSet::new();
    let data: Value = serde_json::from_str(&output("ubus", &["call", "network.interface", "dump"]))
        .unwrap_or_default();
    for iface in data.items("interface") {
        let prefixes = iface
            .items("ipv6-prefix-assignment")
            .iter()
            .map(|p| &p["local-address"]);
        for addr in iface
            .items("ipv4-address")
            .iter()
            .chain(iface.items("ipv6-address"))
            .chain(prefixes)
        {
            if let Ok(ip) = addr.s("address").parse::<IpAddr>() {
                result.insert(ip);
            }
        }
    }
    result
}
pub(super) struct Dns<'a> {
    data: &'a Value,
    providers: &'a Value,
    local: OnceCell<HashSet<IpAddr>>,
}
impl<'a> Dns<'a> {
    pub fn new(data: &'a Value, providers: &'a Value) -> Self {
        Self {
            data,
            providers,
            local: OnceCell::new(),
        }
    }
    fn check_loop(&self, value: &str, label: &str, kind: &str) -> Check {
        let h = host(value.trim());
        let ip = h.parse::<IpAddr>().ok();
        let listen = dns_address();
        let self_dns =
            h.eq_ignore_ascii_case(&listen) || ip.is_some() && ip == listen.parse::<IpAddr>().ok();
        let reason = if self_dns {
            "is sing-box's own DNS listener"
        } else if self.data["settings"].on("dont_touch_dhcp") {
            return Ok(());
        } else if h.eq_ignore_ascii_case("localhost")
            || ip.is_some_and(|ip| ip.is_loopback())
            || h.starts_with("127.") && crate::ip::list_family(h) == Some(4)
        {
            "is this router (loopback)"
        } else if ip.is_some_and(|ip| self.local.get_or_init(addresses).contains(&ip)) {
            "is an address of this router"
        } else {
            return Ok(());
        };
        let dnsmasq = decimal(&self.data.s("dns_port"))
            .filter(|&n| n <= 65535)
            .unwrap_or(53) as i64;
        if self_dns || kind == "udp" && dnsmasq != 0 && port(value.trim(), 53) == dnsmasq {
            return Err(format!("{label} '{value}' {reason}: dnsmasq forwards DNS to sing-box while Prokop runs, so the queries would loop and all DNS would stop. Use an external DNS server, a local resolver on another port, or enable dont_touch_dhcp to keep dnsmasq's own servers. Aborted."));
        }
        log("warn",&format!("{label} '{value}' {reason} but not dnsmasq's DNS port: make sure that resolver does not forward to dnsmasq, which forwards to sing-box while Prokop runs"));
        Ok(())
    }
    fn detour(&self, s: &Value, rule: Option<&str>) -> Check {
        if !s.on("dns_detour_enabled") {
            return Ok(());
        }
        let name = s.s("dns_detour_section");
        if name.is_empty() {
            return Err(match rule{
                None=>"DNS through a section is enabled, but no section is selected. Aborted.".into(),
                Some(id)=>format!("DNS rule '{id}' routes DNS through a section, but no section is selected. Aborted."),
            });
        }
        if rule == Some(&name) {
            return Err(format!(
                "DNS rule '{name}' cannot use itself as a DNS detour. Aborted."
            ));
        }
        let dst = self
            .data
            .items("sections")
            .iter()
            .find(|s| s.s(".name") == name);
        let (prefix, noun) = match rule {
            Some(id) => (format!("DNS rule '{id}'"), "detour section"),
            None => ("DNS through a section".into(), "rule"),
        };
        let Some(dst) = dst.filter(|s| s.flag("enabled", true)) else {
            let reason = if dst.is_none() { "missing" } else { "disabled" };
            return Err(format!(
                "{prefix} references {reason} {noun} '{name}'. Aborted."
            ));
        };
        let action = dst.s("action");
        if !references::available(&action, self.providers) {
            return Err(format!("{prefix} references {noun} '{name}' with unsupported action '{action}'. Select an enabled Connection, VPN, Zapret, Zapret2, or ByeDPI section. Aborted."));
        }
        Ok(())
    }
    pub fn settings(&self) -> Check {
        let s = &self.data["settings"];
        device_policy(s, self.data.items("sections"))?;
        let kind = s.opt("dns_type", "udp");
        if !matches!(kind.as_str(), "udp" | "dot" | "doh" | "doq") {
            return Err(format!(
                "Unsupported DNS protocol type '{kind}'. Use udp, dot, doh, or doq. Aborted."
            ));
        }
        mtls_config(s)?;
        let main = list(s, "dns_server");
        if kind == "doq" && main.iter().any(|s| s.contains(['/', '?', '#'])) {
            return Err(
                "DoQ requires a hostname or address without path or query. Aborted.".into(),
            );
        }
        let strategy = s.opt("dns_strategy", "prefer_ipv4");
        if !matches!(
            strategy.as_str(),
            "prefer_ipv4" | "ipv4_only" | "prefer_ipv6" | "ipv6_only"
        ) {
            return Err(format!("Unsupported DNS strategy '{strategy}'. Use prefer_ipv4, ipv4_only, prefer_ipv6, or ipv6_only. Aborted."));
        }
        let ttl = s.opt("dns_rewrite_ttl", "60");
        let ttl = ttl.trim();
        if !digits(ttl) {
            log(
                "warn",
                &format!("DNS Rewrite TTL '{ttl}' is not a whole number of seconds; 60 is used"),
            );
        } else if ttl.len() > 10 || decimal(ttl) > Some(2147483647) {
            return Err(format!(
                "DNS Rewrite TTL '{ttl}' is too large. Use at most 2147483647 seconds. Aborted."
            ));
        }
        let subnet = s.s("dns_client_subnet");
        let subnet = subnet.trim();
        if !subnet.is_empty() && network::Network::parse(subnet).is_none() {
            return Err(format!("EDNS Client Subnet '{subnet}' is not an IP address or subnet such as 203.0.113.0/24. Aborted."));
        }
        let bootstrap = list(s, "bootstrap_dns_server");
        if main.is_empty() {
            return Err("At least one main DNS server is required. Aborted.".into());
        }
        if bootstrap.is_empty() {
            return Err("At least one Bootstrap DNS server is required. Aborted.".into());
        }
        for v in &main {
            if !server(v) {
                return Err(format!("Invalid main DNS server '{v}'. Aborted."));
            }
            self.check_loop(v, "Main DNS server", &kind)?;
        }
        for v in &bootstrap {
            if !server(v) {
                return Err(format!("Invalid Bootstrap DNS server '{v}'. Aborted."));
            }
            if v.contains(['/', '?', '#', '@']) || crate::ip::list_family(host(v)).is_none() {
                log("warn",&format!("Bootstrap DNS server '{v}' is not a plain IP address; hostnames and URLs need an independent resolver and may fail to bootstrap"));
            }
        }
        for v in &bootstrap {
            self.check_loop(v, "Bootstrap DNS server", "udp")?;
        }
        if recovery::threshold(s, "dns_recovery_success_threshold").is_none() {
            return Err(
                "DNS recovery success threshold must be an integer from 1 to 10. Aborted.".into(),
            );
        }
        if main.len() > 1 || bootstrap.len() > 1 {
            for (k, d) in [
                ("dns_check_interval", "10s"),
                ("dns_recovery_check_interval", "60s"),
                ("dns_check_timeout", "2s"),
            ] {
                required(&s.opt(k, d), &format!("settings.{k}"))?;
            }
            let threshold = s.opt("dns_failover_failure_threshold", "3");
            if !digits(&threshold) || threshold.starts_with('0') {
                return Err(
                    "DNS failover failure threshold must be a positive integer. Aborted.".into(),
                );
            }
        }
        self.detour(s, None)
    }
    pub fn rule(&self, s: &Value) -> Check {
        let name = s.s(".name");
        let kind = s.opt("dns_type", "udp");
        if !matches!(kind.as_str(), "udp" | "dot" | "doh" | "doq") {
            return Err(format!("DNS rule '{name}' uses unsupported protocol '{kind}'. Use udp, dot, doh, or doq. Aborted."));
        }
        let value = s.s("dns_server");
        if kind == "doq" && value.contains(['/', '?', '#']) {
            return Err(
                "DoQ rule requires a hostname or address without path or query. Aborted.".into(),
            );
        }
        if !server(&value) {
            return Err(format!(
                "DNS rule '{name}' has an invalid DNS server '{value}'. Aborted."
            ));
        }
        self.check_loop(&value, &format!("DNS rule '{name}' DNS server"), &kind)?;
        let data = &s["__inputs"];
        if !data.items("subnets").is_empty() {
            return Err(format!("DNS rule '{name}' can use domain-only rule sets, but subnet extraction is enabled. Disable 'Include IP addresses and subnets'. Aborted."));
        }
        if !has_domains(data)
            && !s.list("remote_domain_lists").iter().any(|v| !v.is_empty())
            && data.items("community").is_empty()
            && data.items("rule_sets").is_empty()
            && s.list("domain_ip_lists").is_empty()
            && s.list("fully_routed_ips").is_empty()
        {
            return Err(format!("DNS rule '{name}' must contain at least one domain condition or domain rule set. Aborted."));
        }
        self.detour(s, Some(&name))
    }
}
