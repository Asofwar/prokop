use super::*;

const SKIP4: &str = "dns_intercept_skip4";
const SKIP6: &str = "dns_intercept_skip6";
const LAN6: &str = "dns_intercept_lan6";
fn interfaces_dump() -> Value {
    serde_json::from_str(&output("ubus", &["call", "network.interface", "dump"]))
        .unwrap_or_default()
}
fn delegated(dump: &Value) -> Vec<String> {
    let mut out = vec![];
    for iface in dump.items("interface") {
        for key in ["ipv6-prefix", "ipv6-prefix-assignment"] {
            for p in iface.items(key) {
                let s = format!("{}/{}", p.s("address"), p.s("mask")).to_ascii_lowercase();
                if crate::ip::list_family(&s) == Some(6) && !out.contains(&s) {
                    out.push(s);
                }
            }
        }
    }
    out
}

fn unserved(dns: &Value, dump: &Value, sources: &[&str]) -> Vec<String> {
    let mut devices = std::collections::HashMap::new();
    for iface in dump.items("interface") {
        let values = [iface.s("l3_device"), iface.s("device")];
        devices.insert(iface.s("interface"), values);
    }
    let (mut served, mut excluded) = (HashSet::new(), HashSet::new());
    let only = dns.s("interface");
    for name in only.split_ascii_whitespace() {
        let Some(list) = devices.get(name) else {
            return vec![];
        };
        served.extend(list.iter().map(String::as_str));
    }
    for name in dns.s("notinterface").split_ascii_whitespace() {
        if let Some(list) = devices.get(name) {
            excluded.extend(list.iter().map(String::as_str));
        }
    }
    let mut result = vec![];
    for &name in sources {
        if !name.contains('*')
            && (excluded.contains(name) || (!only.trim().is_empty() && !served.contains(name)))
        {
            let quoted = Value::from(name).to_string();
            if !result.contains(&quoted) {
                result.push(quoted);
            }
        }
    }
    result
}

#[derive(Default)]
pub(super) struct Plan {
    skip: [Vec<String>; 2],
    lan: Vec<String>,
    unserved: Vec<String>,
}
impl Plan {
    pub fn new(data: &Value) -> Option<Self> {
        let settings = &data["settings"];
        if !settings.on("__intercept") {
            return None;
        }
        let dns = &data["dnsmasq"];
        if dns.s("port").trim().parse::<u32>() == Ok(0) {
            log(
                "warn",
                "Client DNS is not intercepted: dnsmasq answers no DNS (port 0)",
            );
            return None;
        }
        let dump = interfaces_dump();
        let names = settings.opt("source_network_interfaces", "br-lan");
        let sources = names.split_ascii_whitespace().collect::<Vec<_>>();
        let skipped = unserved(dns, &dump, &sources);
        if !skipped.is_empty() && skipped.len() == sources.len() {
            log("warn","Client DNS is not intercepted: dnsmasq answers DNS on none of the source interfaces");
            return None;
        }
        Some(Self {
            skip: ["v4", "v6"].map(|k| settings["__excluded"].list(k)),
            lan: delegated(&dump),
            unserved: skipped,
        })
    }

    pub fn sets(&self, nft: &mut Nft) -> Result<()> {
        for (name, kind, list) in [
            (SKIP4, "ipv4_addr", &self.skip[0]),
            (SKIP6, "ipv6_addr", &self.skip[1]),
            (LAN6, "ipv6_addr", &self.lan),
        ] {
            nft.interval(name, kind)?;
            if !list.is_empty() {
                nft.elements(
                    name,
                    &list.join(if nft.rendered.is_some() { ", " } else { "," }),
                )?;
            }
        }
        Ok(())
    }

    pub fn rules(
        &self,
        nft: &mut Nft,
        chain: &str,
        interfaces: &str,
        local: [&str; 2],
    ) -> Result<()> {
        for (i, (ip, set)) in [("ip", SKIP4), ("ip6", SKIP6)].into_iter().enumerate() {
            for proto in ["udp", "tcp"] {
                let mut rule = format!(
                    "{ip} saddr != @{set} {ip} daddr != @{} {ip} daddr != @{set}",
                    local[i]
                );
                if i == 1 {
                    rule += &format!(" ip6 daddr != @{LAN6}");
                }
                rule +=
                    &format!(" fib daddr type != local {proto} dport 53 counter redirect to :53");
                if self.unserved.is_empty() {
                    nft.rule(chain, &format!("iifname @{interfaces} {rule}"))?;
                } else {
                    nft.grouped(
                        chain,
                        &format!("iifname @{interfaces} iifname !="),
                        &format!("{{ {} }}", self.unserved.join(", ")),
                        &rule,
                    )?;
                }
            }
        }
        Ok(())
    }
}

const ALICE4: &str = "prokop_alice_sources";
const ALICE6: &str = "prokop_alice_sources6";
const MAC: &str = "prokop_alice_macs";
const INTERFACES: &str = "prokop_alice_interfaces";
const GAME: [(&str, &str); 2] = [
    ("ip", "prokop_game_sources"),
    ("ip6", "prokop_game_sources6"),
];

impl Nft {
    fn device_guards(&mut self, chain: &str, p: &Priority<'_>, settings: &Value) -> Result<()> {
        self.rule(chain, "fib daddr type local return")?;
        self.rule(chain, &format!("ip daddr @{} return", p.local[0]))?;
        self.rule(chain, &format!("ip6 daddr @{} return", p.local[1]))?;
        let lan = delegated(&interfaces_dump());
        for (ip, key) in [("ip", "v4"), ("ip6", "v6")] {
            let skip = settings["__excluded"].list(key);
            if skip.is_empty() {
                continue;
            }
            for field in ["saddr", "daddr"] {
                self.grouped(
                    chain,
                    &format!("{ip} {field}"),
                    &format!("{{ {} }}", skip.join(", ")),
                    "return",
                )?;
            }
        }
        if !lan.is_empty() {
            self.grouped(
                chain,
                "ip6 daddr",
                &format!("{{ {} }}", lan.join(", ")),
                "return",
            )?;
        }
        Ok(())
    }

    fn alice(&mut self, p: &Priority<'_>, settings: &Value) -> Result<()> {
        let alice = &settings["__alice"];
        if !alice.on("enabled") {
            return Ok(());
        }
        self.interval(ALICE4, "ipv4_addr")?;
        self.interval(ALICE6, "ipv6_addr")?;
        self.mac(MAC)?;
        self.interval(INTERFACES, "ifname")?;
        self.chain("alice_gate", "{ }")?;
        self.chain("alice_dns_gate", "{ }")?;
        self.device_guards("alice_dns_gate", p, settings)?;
        self.rule("alice_gate", &format!("ip daddr {} return", p.fake[0]))?;
        self.rule("alice_gate", &format!("ip6 daddr {} return", p.fake[1]))?;
        let allow = alice["list_mode"] == "allow";
        let direct = "meta l4proto { tcp, udp } counter redirect to :1604";
        for (test, set) in [
            ("iifname", INTERFACES),
            ("ether saddr", MAC),
            ("ip saddr", ALICE4),
            ("ip6 saddr", ALICE6),
        ] {
            self.rule(
                "alice_gate",
                &format!(
                    "{test} @{set} {}",
                    if allow { "return" } else { "counter accept" }
                ),
            )?;
            self.rule(
                "alice_dns_gate",
                &format!("{test} @{set} {}", if allow { "return" } else { direct }),
            )?;
        }
        if allow {
            self.rule("alice_gate", "counter accept")?;
            self.rule("alice_dns_gate", direct)?;
        }
        for proto in ["tcp", "udp"] {
            self.rule(
                "dns_redirect",
                &format!(
                    "iifname @{} {proto} dport 53 jump alice_dns_gate",
                    p.interfaces
                ),
            )?;
        }
        self.rule(
            "mangle",
            &format!("iifname @{} jump alice_gate", p.interfaces),
        )?;
        self.ips(
            ALICE4,
            ALICE6,
            alice.items("ips").iter().filter_map(Value::as_str),
            sets::LIMIT,
        )?;
        if !alice.items("macs").is_empty() {
            self.elements(MAC, &alice.list("macs").join(", "))?;
        }
        if !alice.items("interfaces").is_empty() {
            let names = alice
                .items("interfaces_nft")
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>();
            self.elements(INTERFACES, &names.join(", "))?;
        }
        Ok(())
    }

    pub fn dns_redirect(&mut self, iface: &str, tag: &str, set: &str) -> Result<()> {
        for protocol in ["tcp", "udp"] {
            self.rule("dns_redirect",&format!("iifname @{iface} {tag} saddr @{set} {protocol} dport 53 counter redirect to :1603"))?;
        }
        Ok(())
    }

    pub fn device_dns(&mut self, p: &Priority<'_>, settings: &Value) -> Result<()> {
        if settings.on("gaming_enabled") {
            self.chain("game_dns_gate", "{ }")?;
            self.device_guards("game_dns_gate", p, settings)?;
            self.rule(
                "game_dns_gate",
                "meta l4proto { tcp, udp } redirect to :1604",
            )?;
            self.interval(GAME[0].1, "ipv4_addr")?;
            self.interval(GAME[1].1, "ipv6_addr")?;
            self.ips(
                GAME[0].1,
                GAME[1].1,
                settings.list("gaming_ips").iter().map(String::as_str),
                sets::LIMIT,
            )?;
            for (ip, set) in GAME {
                for proto in ["tcp", "udp"] {
                    self.rule(
                        "dns_redirect",
                        &format!(
                            "iifname @{} {ip} saddr @{set} {proto} dport 53 jump game_dns_gate",
                            p.interfaces
                        ),
                    )?;
                }
            }
        }
        self.alice(p, settings)?;
        self.dns_redirect(p.interfaces, "ip", sets::DNS4)?;
        self.dns_redirect(p.interfaces, "ip6", sets::DNS6)
    }

    pub fn gaming(&mut self, p: &Priority<'_>) -> Result<()> {
        for (ip, set) in GAME {
            self.rule(
                "game_rules",
                &format!("{ip} saddr @{set} meta l4proto udp return"),
            )?;
            self.rule(
                "game_rules",
                &format!(
                    "{ip} saddr @{set} meta l4proto tcp meta mark set {} return",
                    p.mark
                ),
            )?;
        }
        for (i, (ip, set)) in GAME.into_iter().enumerate() {
            self.rule_op(
                "insert",
                "mangle",
                &format!(
                    "iifname @{} {ip} saddr @{set} {ip} daddr != {} meta l4proto udp return",
                    p.interfaces, p.fake[i]
                ),
            )?;
        }
        Ok(())
    }
}
