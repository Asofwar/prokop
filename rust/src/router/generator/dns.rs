use super::*;

pub(super) const MAIN: &str = "dns-server";
pub(in crate::router) const BOOT: &str = "bootstrap-dns-server";
pub(super) const FAKE: &str = "fakeip-server";

pub(crate) fn host(url: &str) -> &str {
    let raw = url.split_once("://").map_or(url, |(_, v)| v);
    let authority = raw
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('@')
        .next()
        .unwrap_or("");
    if let Some((v, _)) = authority.strip_prefix('[').and_then(|v| v.split_once(']')) {
        return v;
    }
    match authority.split_once(':') {
        Some((name, rest)) if !rest.contains(':') => name,
        _ => authority,
    }
}

pub(crate) fn port(url: &str, fallback: i64) -> i64 {
    let authority = url
        .split_once("://")
        .map_or(url, |(_, v)| v)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('@')
        .next()
        .unwrap_or("");
    let part = if authority.starts_with('[') {
        authority.split_once("]:").map(|(_, p)| p)
    } else {
        authority
            .split_once(':')
            .filter(|(_, rest)| !rest.contains(':'))
            .map(|(_, p)| p)
    };
    part.filter(|p| !p.is_empty())
        .map_or(fallback, |p| p.parse().unwrap_or_default())
}

fn servers(s: &Value, key: &str) -> Vec<String> {
    let mut list: Vec<_> = s
        .list(key)
        .iter()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .collect();
    if list.is_empty() {
        list.push("77.88.8.8".to_owned());
    }
    list
}

pub(in crate::router) fn mtls_config(
    s: &Value,
) -> std::result::Result<Option<Value>, &'static str> {
    if !s.on("dns_mtls_enabled") {
        return Ok(None);
    }
    if s.s("dns_type") != "doh" {
        return Err("DNS mTLS requires the DoH protocol.");
    }
    let name = s.s("dns_mtls_host");
    if name.len() > 253
        || name.split('.').any(|l| {
            l.is_empty()
                || l.len() > 63
                || l.starts_with('-')
                || l.ends_with('-')
                || !l.bytes().all(|b| b == b'-' || b.is_ascii_alphanumeric())
        })
    {
        return Err("DNS mTLS host must be a hostname without a scheme, port or path.");
    }
    if !servers(s, "dns_server")
        .iter()
        .any(|v| host(v).eq_ignore_ascii_case(&name))
    {
        return Err("DNS mTLS host must match a configured main DoH server.");
    }
    let cert = s.s("dns_mtls_client_certificate");
    let key = s.s("dns_mtls_client_key");
    if [&cert, &key]
        .iter()
        .any(|p| !p.starts_with('/') || p.ends_with('/') || p.bytes().any(|b| b.is_ascii_control()))
    {
        return Err("DNS mTLS requires absolute client certificate and key file paths.");
    }
    Ok(Some(
        json!({"enabled":true,"server_name":name,"client_certificate_path":cert,"client_key_path":key}),
    ))
}

pub(super) fn server(
    tag: &str,
    kind: &str,
    address: &str,
    detour: &str,
    s: &Value,
) -> Result<Value> {
    let name = host(address);
    let raw = address.split_once("://").map_or(address, |(_, p)| p);
    let path = raw
        .find('/')
        .map(|start| raw[start..].split('?').next().unwrap_or(""))
        .unwrap_or_default();
    let (kind, default) = match kind {
        "udp" => ("udp", 53),
        "dot" => ("tls", 853),
        "doq" if !path.is_empty() || address.contains(['?', '#']) => {
            return Err(invalid("DoQ does not accept a path or query"))
        }
        "doq" => ("quic", 853),
        "doh" => ("https", 443),
        _ => return Err(invalid(format!("unsupported dns_type {kind}"))),
    };
    let mut v = json!({"type":kind,"tag":tag,"server":name,"server_port":port(address,default)});
    if kind == "https" {
        if !path.is_empty() {
            set(&mut v, "path", path);
        }
        if let Some(tls) = mtls_config(s)
            .ok()
            .flatten()
            .filter(|v| v.s("server_name").eq_ignore_ascii_case(name))
        {
            v["tls"] = tls;
        }
    }
    if crate::ip::list_family(name).is_none() {
        set(&mut v, "domain_resolver", BOOT);
    }
    if !detour.is_empty() {
        set(&mut v, "detour", detour);
    }
    Ok(v)
}

pub(in crate::router) fn bootstrap(tag: &str, address: &str) -> Value {
    let name = host(address);
    json!({"type":"udp","tag":tag,"server":if name.is_empty(){address}else{name},"server_port":port(address,53)})
}

pub(in crate::router) struct Dns {
    pub servers: Vec<Value>,
    pub rules: Vec<Value>,
    pub inbounds: Vec<Value>,
    pub sniff: Vec<String>,
}

pub(in crate::router) struct Selection {
    pub main: Vec<String>,
    pub boot: Vec<String>,
    pub kind: String,
    pub detour: String,
    pub main_index: usize,
    pub boot_index: usize,
}
impl Selection {
    pub fn load(s: &Value, st: &Value, strict: bool) -> Result<Self> {
        let main = servers(s, "dns_server");
        let boot = servers(s, "bootstrap_dns_server");
        let kind = s.opt("dns_type", "udp");
        let target = s.s("dns_detour_section");
        let detour = if s.on("dns_detour_enabled") && !target.is_empty() {
            out_tag(&target)
        } else {
            String::new()
        };
        let matches = st.s("version") == "1"
            && st.s("dns_type") == kind
            && st.s("dns_detour") == detour
            && strings(&st["main_servers"]) == main
            && strings(&st["bootstrap_servers"]) == boot;
        if strict && !matches {
            return Err(invalid(
                "DNS failover state does not match the current UCI configuration",
            ));
        }
        let active = |key: &str, len: usize| {
            if matches {
                st.s(key)
                    .parse::<usize>()
                    .ok()
                    .filter(|&i| i < len)
                    .unwrap_or_default()
            } else {
                0
            }
        };
        Ok(Self {
            main_index: active("main_index", main.len()),
            boot_index: active("bootstrap_index", boot.len()),
            main,
            boot,
            kind,
            detour,
        })
    }
    pub fn multiple(&self) -> bool {
        self.main.len() > 1 || self.boot.len() > 1
    }
    pub fn json(&self) -> Value {
        json!({"version":1,"dns_type":self.kind,"dns_detour":self.detour,
            "main_servers":self.main,"bootstrap_servers":self.boot,
            "main_index":self.main_index,"bootstrap_index":self.boot_index})
    }
}
pub(in crate::router) fn health_port(group: &str, index: usize) -> i64 {
    let base = env_or("PROKOP_DNS_HEALTH_PORT_BASE", "10053")
        .parse::<i64>()
        .unwrap_or(10053);
    base.saturating_add(if group == "active" {
        2000
    } else {
        (index as i64)
            .saturating_mul(2)
            .saturating_add(i64::from(group == "bootstrap"))
    })
}

impl Dns {
    fn probe(&mut self, name: &str, tag: &str, port: i64) {
        let listen = env_or("PROKOP_DNS_HEALTH_ADDRESS", &dns_address());
        self.inbounds
            .push(json!({"type":"direct","tag":name,"listen":listen,"listen_port":port}));
        self.rules
            .push(json!({"action":"route","inbound":name,"server":tag,"disable_cache":true}));
        self.sniff.push(name.to_string());
    }

    pub fn new(s: &Value) -> Result<Self> {
        let st = read_json(env_or(
            "PROKOP_DNS_FAILOVER_STATE_FILE",
            "/var/run/prokop/dns-failover.json",
        ));
        Self::with_state(s, &st, false)
    }

    pub fn with_state(s: &Value, st: &Value, strict: bool) -> Result<Self> {
        let Selection {
            main,
            boot,
            kind,
            detour,
            main_index,
            boot_index,
        } = Selection::load(s, st, strict)?;
        let mut result = Self {
            servers: vec![
                bootstrap(BOOT, &boot[boot_index]),
                server(MAIN, &kind, &main[main_index], &detour, s)?,
            ],
            inbounds: vec![],
            rules: vec![],
            sniff: vec![],
        };
        if main.len() > 1 || boot.len() > 1 {
            result.probe("dns-health-active-main-in", MAIN, health_port("active", 0));
        }
        for (group, list) in [("main", main), ("bootstrap", boot)] {
            if list.len() < 2 {
                continue;
            }
            for (index, addr) in list.iter().enumerate() {
                let id = format!("dns-health-{group}-{}", index + 1);
                let tag = format!("{id}-server");
                let up = if group == "main" {
                    server(&tag, &kind, addr, &detour, s)?
                } else {
                    bootstrap(&tag, addr)
                };
                result.servers.push(up);
                result.probe(&format!("{id}-in"), &tag, health_port(group, index));
            }
        }
        Ok(result)
    }
}

#[test]
fn url_authority_ignores_credentials_and_at_signs_outside_the_host() {
    for reference in [
        "https://user:pass@example.org:8443/list@HEAD?q=x@y#z@a",
        "https://example.org:8443/?q=x@y",
    ] {
        assert_eq!(host(reference), "example.org");
        assert_eq!(port(reference, 443), 8443);
    }
    let ipv6 = "https://user:pass@[2001:db8::1]:8443/list@HEAD";
    assert_eq!(host(ipv6), "2001:db8::1");
    assert_eq!(port(ipv6, 443), 8443);
}

#[test]
fn dns_over_quic_resolves_hostnames_and_accepts_a_custom_port() {
    for (name, port) in [("dns.example.com", 853), ("dns.example.com:8853", 8853)] {
        let dns = server("custom", "doq", name, "", &json!({})).unwrap();
        assert_eq!(dns["type"], "quic");
        assert_eq!(dns["server_port"], port);
        assert_eq!(dns["server"], "dns.example.com");
    }
}
