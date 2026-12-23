use super::*;
use priority::{V4, V6};

pub(super) const LOCAL4:&str="0.0.0.0/8,10.0.0.0/8,100.64.0.0/10,127.0.0.0/8,169.254.0.0/16,172.16.0.0/12,192.0.0.0/24,192.0.2.0/24,192.88.99.0/24,192.168.0.0/16,198.51.100.0/24,203.0.113.0/24,224.0.0.0/4,240.0.0.0-255.255.255.255";
pub(super) const LOCAL6: &str =
    "::/128,::1/128,64:ff9b::/96,100::/64,2001:db8::/32,fc00::/7,fe80::/10,ff00::/8";

fn marked(value: u32) -> String {
    format!("meta mark & 0x{:08x} == 0x{value:08x}", 0xff0000ff | value)
}

impl Nft {
    pub fn fake(&mut self, iface: Option<&str>, ranges: [&str; 2], mark: &str) -> Result<()> {
        let chain = if iface.is_some() {
            "mangle"
        } else {
            "mangle_output"
        };
        let prefix = iface.map(|s| format!("iifname @{s} ")).unwrap_or_default();
        for (ip, range) in ["ip", "ip6"].into_iter().zip(ranges) {
            for proto in ["tcp", "udp"] {
                self.rule(chain,&format!("{prefix}{ip} daddr {range} meta l4proto {proto} meta mark set {mark} counter"))?;
            }
        }
        Ok(())
    }
    fn base(&mut self, p: &Priority<'_>, settings: &Value, options: &Base<'_>) -> Result<()> {
        self.create()?;
        self.interval(p.local[0], "ipv4_addr")?;
        self.elements(p.local[0], LOCAL4)?;
        self.interval(p.local[1], "ipv6_addr")?;
        self.elements(p.local[1], LOCAL6)?;
        self.interval(sets::DNS4, "ipv4_addr")?;
        self.interval(sets::DNS6, "ipv6_addr")?;
        let iface = p.interfaces;
        self.interval(iface, "ifname")?;
        for name in options.sources.split_ascii_whitespace() {
            self.elements(iface, &json!(name).to_string())?;
        }
        self.chain(
            "dns_redirect",
            "{ type nat hook prerouting priority -101; policy accept; }",
        )?;
        self.chain(
            "mangle",
            "{ type filter hook prerouting priority -149; policy accept; }",
        )?;
        self.chain(
            "mangle_output",
            "{ type route hook output priority -150; policy accept; }",
        )?;
        self.chain("priority_rules", "{ }")?;
        self.chain("priority_output_rules", "{ }")?;
        self.rule("priority_output_rules", "meta mark != 0 return")?;
        let gaming = settings.on("gaming_enabled");
        if gaming {
            self.chain("game_rules", "")?;
        }
        self.chain(
            "proxy",
            "{ type filter hook prerouting priority -99; policy accept; }",
        )?;
        self.device_dns(p, settings)?;
        self.rule("mangle", &format!("iifname != @{iface} return"))?;
        self.rule("mangle", "ct direction reply return")?;
        self.rule("mangle", "ct status dnat return")?;
        let locals = [
            "fib daddr type local return".into(),
            format!("ip daddr @{} return", p.local[0]),
            format!(
                "ip6 daddr @{} ip6 daddr != {} return",
                p.local[1], p.fake[1]
            ),
        ];
        self.rule("mangle", &locals[0])?;
        for rule in &locals[1..] {
            self.rule("mangle", &format!("iifname @{iface} {rule}"))?;
        }
        if gaming {
            self.rule("mangle", "jump game_rules")?;
        }
        self.rule("mangle", "jump priority_rules")?;
        self.fake(Some(iface), p.fake, p.mark)?;
        self.rule("proxy", "ct status dnat return")?;
        let addr6 = options.addr6.trim_start_matches('[').trim_end_matches(']');
        for (ip, target) in [
            ("ip", format!(":{}", options.port)),
            ("ip6", format!("[{addr6}]:{}", options.port)),
        ] {
            for proto in ["tcp", "udp"] {
                self.rule("proxy",&format!("meta mark & {0} == {0} meta l4proto {proto} tproxy {ip} to {target} counter",p.mark))?;
            }
        }
        self.rule("mangle_output", "ct direction reply return")?;
        for rule in &locals {
            self.rule("mangle_output", rule)?;
        }
        let out = num(options.outbound).ok_or_else(failed)?;
        self.rule("mangle_output", &format!("{} counter return", marked(out)))?;
        self.rule("mangle_output", "jump priority_output_rules")?;
        if gaming {
            self.gaming(p)?;
        }
        if options.ntp {
            for chain in ["mangle", "mangle_output"] {
                self.rule_op("insert", chain, "udp dport 123 return")?;
            }
        }
        Ok(())
    }

    fn provider(&mut self, snapshot: &Value, action: &str, params: &[&str]) -> Result<()> {
        if !fs::metadata(arg(params, 0)).is_ok_and(|s| s.permissions().mode() & 0o111 != 0) {
            return Ok(());
        }
        let chain = "mangle_output";
        for (index, s) in snapshot
            .items("sections")
            .iter()
            .filter(|s| s.flag("enabled", true) && s["action"] == action)
            .enumerate()
        {
            let base = num(arg(params, 1))
                .and_then(|v| v.checked_add(index as u32 + 1))
                .ok_or_else(failed)?;
            let number = arg(params, 2)
                .parse::<i64>()
                .unwrap_or(0)
                .checked_add(index as i64)
                .filter(|n| *n >= 0)
                .ok_or_else(failed)?;
            if index == 0 {
                for mask in [arg(params, 3), arg(params, 4)] {
                    self.rule(chain, &format!("meta mark & {mask} == {mask} return"))?;
                }
            }
            let limits = &s["__inputs"]["limits"];
            let start = marked(base);
            let queue = format!("counter queue num {number} bypass");
            for proto in ["tcp", "udp"] {
                let count = limits.number(proto, 0);
                let check = match count {
                    0 => String::new(),
                    1 => " ct original packets 1".into(),
                    n => format!(" ct original packets 1-{n}"),
                };
                self.rule(
                    chain,
                    &format!("{start} meta l4proto {proto}{check} {queue}"),
                )?;
                if proto == "tcp" && count > 0 && !limits.items("keepalive_tcp_ports").is_empty() {
                    self.grouped(
                        chain,
                        &format!("{start} tcp dport"),
                        &format!("{{ {} }}", limits.list("keepalive_tcp_ports").join(", ")),
                        &queue,
                    )?;
                }
            }
        }
        Ok(())
    }
}

struct Base<'a> {
    sources: String,
    outbound: &'a str,
    port: &'a str,
    addr6: &'a str,
    ntp: bool,
}
pub(super) fn build(data: &Value, mode: &str, argv: &[&str]) -> Result<()> {
    if mode.starts_with("nft-create-provider-output-rules-") {
        return Nft::new(arg(argv, 0)).provider(
            data,
            arg(argv, 1),
            argv.get(2..).unwrap_or_default(),
        );
    }
    let full = mode.ends_with("runtime-from-uci");
    let manual = mode == "nft-create-runtime-base";
    let min = if full {
        21
    } else if manual {
        12
    } else {
        10
    };
    require(argv.len() >= min)?;
    let args = if full { &argv[1..] } else { argv };
    let mut nft = Nft::new(args[0]);
    let settings = &data["settings"];
    let voice = settings.s("__voice_ports");
    let j = if manual { 7 } else { 6 };
    let k = if full {
        20
    } else if manual {
        12
    } else {
        10
    };
    let p = Priority {
        interfaces: args[5],
        local: [args[1], field_or(args, k, "localv6")],
        mark: args[j],
        voice: &voice,
        fake: [field_or(args, j + 2, V4), field_or(args, k + 3, V6)],
    };
    let base = Base {
        sources: if manual {
            args[6].to_owned()
        } else {
            settings.opt("source_network_interfaces", "br-lan")
        },
        outbound: args[j + 1],
        port: args[j + 3],
        addr6: field_or(args, k + 4, "::1"),
        ntp: if manual {
            yes(args[11])
        } else {
            settings.on("exclude_ntp")
        },
    };
    // A failed route check must leave the currently active nft table intact.
    if full {
        log("debug", "Building nftables runtime model");
        require(route::action(
            "ensure-tproxy-route-rule",
            &[argv[0], p.mark],
        ))?;
    }
    if mode == "nft-rebuild-runtime-from-uci" {
        log("debug", "Applying nftables runtime rules");
        let staging = !env_or("PROKOP_NFT_BATCH_FILE", "").is_empty();
        if staging {
            nft.create()?;
        }
        if staging || guard::table_present(args[0]) {
            nft.emit("delete", "table", &[])?;
        }
    }
    nft.base(&p, settings, &base)?;
    if full {
        if !dns_sources(data.items("sections"), &HashSet::new())
            .1
            .is_empty()
        {
            nft.mac(sets::DNS_MAC)?;
            nft.dns_redirect(p.interfaces, "ether", sets::DNS_MAC)?;
        }
        if let Some(plan) = intercept::Plan::new(data) {
            plan.sets(&mut nft)?;
            plan.rules(&mut nft, "dns_redirect", p.interfaces, p.local)?;
        }
        nft.priorities(data, &p)?;
        nft.provider(data, "zapret", &args[10..15])?;
        nft.provider(data, "zapret2", &args[15..20])?;
        nft.fake(None, p.fake, p.mark)?;
    }
    Ok(())
}
