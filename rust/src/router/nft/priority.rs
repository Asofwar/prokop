//! The same ordered matches feed the live chains and the durable kill switch.
//! Output packets have neither a client interface nor a link-layer source.
use super::*;

pub(super) const V4: &str = "198.18.0.0/15";
pub(super) const V6: &str = "fc00::/18";
const FAMILIES: [(&str, &str, usize); 2] = [("ip", "", 0), ("ip6", "6", 1)];
pub(super) struct Priority<'a> {
    pub interfaces: &'a str,
    pub local: [&'a str; 2],
    pub mark: &'a str,
    pub fake: [&'a str; 2],
    pub voice: &'a str,
}

impl Rule<'_> {
    // An IP and a MAC are alternatives. Exclusions are conjunctive. The
    // MAC exclusion on a live capture is handled by its own return chain.
    fn variants(&self, ip: &str, suffix: &str, link: bool, native: bool) -> Vec<String> {
        let mut guard = String::new();
        if !self.exclude.is_empty() {
            guard += &format!("{ip} saddr != @{}_excluded_sources{suffix} ", self.prefix);
        }
        if native && self.has_mac(EXCLUDED) {
            guard += &format!("ether saddr != @{}_excluded_sources_mac ", self.prefix);
        }
        if self.sources.is_empty() && !self.has_mac(SOURCE) {
            return vec![guard];
        }
        let mut result = Vec::new();
        if !self.sources.is_empty() {
            result.push(format!(
                "{ip} saddr @{}_sources{suffix} {guard}",
                self.prefix
            ));
        }
        if link && self.has_mac(SOURCE) {
            result.push(format!("ether saddr @{}_sources_mac {guard}", self.prefix));
        }
        result
    }
}

enum Match {
    Plain,
    Tuple,
    Subnet,
    Voice,
    Port,
}
impl Match {
    fn protocols(&self) -> &'static [&'static str] {
        match self {
            Self::Plain => &[""],
            Self::Voice => &["udp"],
            _ => &["tcp", "udp"],
        }
    }
    fn destination(&self, prefix: &str, ip: &str, suffix: &str, proto: &str) -> String {
        match self{
            Self::Plain=>format!("{ip} daddr @{prefix}_subnets{suffix}"),
            Self::Tuple=>format!("{ip} daddr . {proto} dport @{prefix}_ip{suffix}_ports"),
            Self::Subnet=>format!("{ip} daddr @{prefix}_port_subnets{suffix} {proto} dport @{prefix}_subnet_ports"),
            Self::Voice=>format!("{ip} daddr @{prefix}_udp_port_subnets{suffix} udp dport @{prefix}_udp_subnet_ports"),
            Self::Port=>format!("{proto} dport @{prefix}_ports")
        }
    }
}

impl Nft {
    fn device_sets(&mut self, r: &Rule<'_>, guard: bool) -> Result<()> {
        for key in ["sources", "excluded_sources", "fully_sources"] {
            if guard && key == "fully_sources" {
                continue;
            }
            for (suffix, kind) in [("", "ipv4_addr"), ("6", "ipv6_addr")] {
                let name = r.set(&format!("{key}{suffix}"));
                self.interval(&name, kind)?;
                if guard {
                    self.emit("flush", "set", &[&name])?;
                }
            }
        }
        for (field, key) in [
            (SOURCE, "sources_mac"),
            (EXCLUDED, "excluded_sources_mac"),
            (FULL, "fully_sources_mac"),
        ] {
            if !r.has_mac(field) || (guard && field == FULL) {
                continue;
            }
            let name = r.set(key);
            self.mac(&name)?;
            if guard {
                self.emit("flush", "set", &[&name])?;
            }
        }
        Ok(())
    }
    fn priority_sets(&mut self, r: &Rule<'_>) -> Result<()> {
        for (key, kind) in [
            ("subnets", "ipv4_addr"),
            ("subnets6", "ipv6_addr"),
            ("ports", "inet_service"),
            ("ip_ports", "ipv4_addr . inet_service"),
            ("ip6_ports", "ipv6_addr . inet_service"),
            ("port_subnets", "ipv4_addr"),
            ("port_subnets6", "ipv6_addr"),
            ("subnet_ports", "inet_service"),
            ("udp_port_subnets", "ipv4_addr"),
            ("udp_port_subnets6", "ipv6_addr"),
            ("udp_subnet_ports", "inet_service"),
        ] {
            self.interval(&r.set(key), kind)?;
        }
        self.device_sets(r, false)
    }

    fn full_route(&mut self, r: &Rule<'_>, p: &Priority<'_>, verdict: &str) -> Result<()> {
        if !r.full {
            return Ok(());
        }
        for mac in [false, true] {
            if (mac && !r.has_mac(FULL))
                || (!mac && r.has_mac(FULL) && r.data["devices"][FULL].items("ips").is_empty())
            {
                continue;
            }
            for (ip, suffix, i) in FAMILIES {
                let source = if mac {
                    format!("ether saddr @{}_fully_sources_mac", r.prefix)
                } else {
                    format!("{ip} saddr @{}_fully_sources{suffix}", r.prefix)
                };
                let mut base = format!(
                    "iifname @{} {source} {ip} daddr != @{}",
                    p.interfaces, p.local[i]
                );
                if !r.exclude.is_empty() {
                    base += &format!(" {ip} saddr != @{}_excluded_sources{suffix}", r.prefix);
                }
                if r.policy == "bypass" {
                    self.rule(
                        "priority_rules",
                        &format!("{base} {ip} daddr != {} {verdict}", p.fake[i]),
                    )?;
                } else {
                    for proto in ["tcp", "udp"] {
                        self.rule(
                            "priority_rules",
                            &format!("{base} meta l4proto {proto} {verdict}"),
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    fn pair(
        &mut self,
        r: &Rule<'_>,
        p: &Priority<'_>,
        kind: &Match,
        verdict: &str,
        link_verdict: &str,
    ) -> Result<()> {
        for link in [true, false] {
            if !link && r.action == "byedpi" {
                continue;
            }
            let chain = if link {
                "priority_rules"
            } else {
                "priority_output_rules"
            };
            let end = if link { link_verdict } else { verdict };
            let start = if link {
                format!("iifname @{} ", p.interfaces)
            } else {
                String::new()
            };
            let sources = FAMILIES.map(|(ip, suffix, _)| r.variants(ip, suffix, link, false));
            for proto in kind.protocols() {
                for (src4, src6) in sources[0].iter().zip(&sources[1]) {
                    for ((ip, suffix, i), source) in FAMILIES.into_iter().zip([src4, src6]) {
                        let mut rule =
                            format!("{}{}{} daddr != @{} ", start, source, ip, p.local[i]);
                        if r.policy == "bypass" {
                            rule += &format!("{ip} daddr != {} ", p.fake[i]);
                        }
                        rule += &kind.destination(&r.prefix, ip, suffix, proto);
                        if matches!(kind, Match::Plain)
                            && r.policy == "capture"
                            && self.verdict.is_none()
                        {
                            self.grouped(
                                chain,
                                &format!("{rule} meta l4proto"),
                                "{ tcp, udp }",
                                end,
                            )?;
                        } else {
                            self.rule(chain, &format!("{rule} {end}"))?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub fn priority(&mut self, r: &Rule<'_>, p: &Priority<'_>) -> Result<()> {
        if !r.needs_sets() {
            return Ok(());
        }
        self.priority_sets(r)?;
        let verdict = self.verdict.clone().unwrap_or_else(|| {
            if r.policy == "bypass" {
                "counter accept".into()
            } else {
                format!("meta mark set {} counter accept", p.mark)
            }
        });
        let link = if r.has_mac(EXCLUDED) {
            let chain = r.set("mac_excl");
            self.chain(&chain, "{ }")?;
            self.rule(
                &chain,
                &format!("ether saddr @{}_excluded_sources_mac return", r.prefix),
            )?;
            self.rule(
                &chain,
                if verdict == "return" {
                    "accept"
                } else {
                    &verdict
                },
            )?;
            format!("jump {chain}")
        } else {
            verdict.clone()
        };
        self.full_route(r, p, &verdict)?;
        if r.ips && !r.ports.is_empty() {
            self.elements(&r.set("subnet_ports"), &r.ports)?;
        }
        if r.discord {
            self.elements(&r.set("udp_subnet_ports"), p.voice)?;
        }
        for (cond, kind) in [
            (r.ips && r.ports.is_empty(), Match::Plain),
            (r.ips && r.tuples, Match::Tuple),
            (r.ips && !r.ports.is_empty(), Match::Subnet),
            (r.discord, Match::Voice),
            (r.port_only(), Match::Port),
        ] {
            if cond {
                self.pair(r, p, &kind, &verdict, &link)?;
            }
        }
        Ok(())
    }

    fn target(&mut self, port: i64, i: usize) -> Result<String> {
        let family = if i == 0 { 4 } else { 6 };
        let name = format!("prokop_native_{port}_{family}");
        self.set(
            &name,
            &format!("{{ type ipv{family}_addr; flags timeout; timeout 1h; size 65536; }}"),
        )?;
        Ok(name)
    }
    pub fn native_guard(&mut self, snapshot: &Value) -> Result<()> {
        let protected = |s: &&Value| {
            s.flag("enabled", true) && s.on("kill_switch") && s["dns_mode"] == "native"
        };
        let mut entries = snapshot
            .items("sections")
            .iter()
            .filter(protected)
            .peekable();
        if entries.peek().is_none() {
            return Ok(());
        }
        let interfaces = interfaces(&snapshot["settings"])?;
        require(!interfaces.is_empty())?;
        let table = std::mem::replace(&mut self.table, "ProkopNativeGuard".into());
        self.create()?;
        self.chain(
            "guard",
            "{ type filter hook forward priority -6; policy accept; }",
        )?;
        self.emit("flush", "chain", &["guard"])?;
        self.rule("guard", "ct direction reply return")?;
        self.rule("guard", "ct status dnat return")?;
        self.emit(
            "add",
            "rule",
            &[
                "guard",
                "iifname",
                "!=",
                "{",
                &interfaces.join(", "),
                "}",
                "return",
            ],
        )?;
        for section in entries {
            let r = Rule::new(section);
            self.device_sets(&r, true)?;
            self.sources(&r)?;
            for (ip, suffix, i) in FAMILIES {
                let set = self.target(native_port(&r.named()), i)?;
                for source in r.variants(ip, suffix, true, true) {
                    self.rule(
                        "guard",
                        &format!(
                            "{source}{ip} daddr @{set} meta l4proto {{ tcp, udp }} counter reject"
                        ),
                    )?;
                }
            }
        }
        self.table = table;
        Ok(())
    }
    fn native(&mut self, r: &Rule<'_>, p: &Priority<'_>) -> Result<()> {
        let via = &r.data["tunnel"];
        let port = native_port(&r.named());
        let mark = if via.is_object() {
            via.s("mark")
        } else {
            format!("0x{:08x}", num(p.mark).ok_or_else(failed)? | port as u32)
        };
        for (ip, suffix, i) in FAMILIES {
            let set = self.target(port, i)?;
            for source in r.variants(ip, suffix, true, true) {
                self.rule("priority_rules",&format!("iifname @{} {source}{ip} daddr != {} {ip} daddr @{set} meta l4proto {{ tcp, udp }} meta mark set {mark} counter accept",p.interfaces,p.fake[i]))?;
            }
            if !via.is_object() {
                let (family, addr) = if i == 0 {
                    ("ipv4", "127.0.0.1")
                } else {
                    ("ipv6", "[::1]")
                };
                let m =
                    format!("meta mark {mark} meta nfproto {family} meta l4proto {{ tcp, udp }}");
                self.rule(
                    "native_proxy",
                    &format!("{m} tproxy {ip} to {addr}:{port} counter accept"),
                )?;
                self.rule("native_proxy", &format!("{m} counter drop"))?;
            }
        }
        Ok(())
    }
    pub fn priorities(&mut self, data: &Value, p: &Priority<'_>) -> Result<()> {
        self.native_guard(data)?;
        let mut native = false;
        for s in data
            .items("sections")
            .iter()
            .filter(|s| s.flag("enabled", true))
        {
            let rule = Rule::new(s);
            self.priority(&rule, p)?;
            if !rule.native {
                continue;
            }
            if !native {
                self.chain("native_proxy", "{ }")?;
                self.rule("native_proxy", "ct status dnat return")?;
                self.rule_op(
                    "insert",
                    "proxy",
                    &format!("meta mark & {0} == {0} jump native_proxy", p.mark),
                )?;
                native = true;
            }
            self.native(&rule, p)?;
        }
        Ok(())
    }
}

pub(super) fn interfaces(settings: &Value) -> Result<Vec<String>> {
    settings
        .opt("source_network_interfaces", "br-lan")
        .split_ascii_whitespace()
        .map(|name| {
            require(valid_iface(name))?;
            Ok(json!(name).to_string())
        })
        .collect()
}

pub(super) fn fixture(snapshot: &Value, args: &[&str]) -> Result<()> {
    let voice = snapshot["settings"].s("__voice_ports");
    let p = Priority {
        interfaces: arg(args, 1),
        local: [arg(args, 2), field_or(args, 3, "localv6")],
        mark: arg(args, 4),
        fake: [field_or(args, 5, V4), field_or(args, 6, V6)],
        voice: &voice,
    };
    Nft::new(arg(args, 0)).priorities(snapshot, &p)
}
