use super::*;
use dns::{FAKE, MAIN};
use sets::Sets;

const MASQ: &str = "dnsmasq-server";
const DOMAIN_KEYS: [&str; 4] = ["domain", "domain_suffix", "domain_keyword", "domain_regex"];

fn single<T: Into<Value> + Clone>(items: &[T]) -> Value {
    if items.len() == 1 {
        items[0].clone().into()
    } else {
        Value::Array(items.iter().cloned().map(Into::into).collect())
    }
}

fn merge(into: &mut Value, fields: &Value) {
    if let Some(map) = fields.as_object() {
        for (k, v) in map {
            into[k] = v.clone();
        }
    }
}

#[derive(Clone, Copy)]
struct Source<'a> {
    key: &'static str,
    addresses: &'a [Value],
}

const EMPTY: Source = Source {
    key: "source_ip_cidr",
    addresses: &[],
};

impl<'a> Source<'a> {
    fn variants(set: &'a Value) -> Vec<Self> {
        let mut out = Vec::new();
        for (field, key) in [("ips", "source_ip_cidr"), ("macs", "source_mac_address")] {
            let addresses = set.items(field);
            if !addresses.is_empty() {
                out.push(Self { key, addresses })
            }
        }
        out
    }

    fn apply(&self, v: &mut Value, dns: bool, compact: bool) {
        if self.addresses.is_empty() {
            return;
        }
        if dns {
            v["inbound"] = json!(["source-dns-in"]);
        }
        v[self.key] = if compact {
            single(self.addresses)
        } else {
            json!(self.addresses)
        };
    }
}

fn exclude(rule: Value, negative: &[Source]) -> Value {
    if negative.is_empty() {
        return rule;
    }
    // Move matchers into the logical rule. A single field can contain
    // thousands of domains, repeated for every source variant.
    let mut action = serde_json::Map::new();
    let mut conditions = serde_json::Map::new();
    if let Value::Object(fields) = rule {
        for (k, v) in fields {
            if matches!(
                k.as_str(),
                "action" | "outbound" | "server" | "rewrite_ttl" | "strategy"
            ) {
                action.insert(k, v);
            } else {
                conditions.insert(k, v);
            }
        }
    }
    let mut rules = Vec::new();
    if !conditions.is_empty() {
        rules.push(Value::Object(conditions));
    }
    for src in negative {
        rules.push(json!({(src.key):single(src.addresses),"invert":true}));
    }
    if rules.len() == 1 {
        if let Some(Value::Object(fields)) = rules.pop() {
            action.extend(fields);
        }
    } else {
        action.insert("type".into(), "logical".into());
        action.insert("mode".into(), "and".into());
        action.insert("rules".into(), Value::Array(rules));
    }
    Value::Object(action)
}

#[derive(Default)]
pub(super) struct DnsSources {
    ips: Vec<Value>,
    macs: Vec<Value>,
}
impl DnsSources {
    pub fn is_empty(&self) -> bool {
        self.ips.is_empty() && self.macs.is_empty()
    }
}

pub(super) fn dns_sources(sections: &[Value]) -> DnsSources {
    let mut result = DnsSources::default();
    let mut seen = HashSet::new();
    for s in sections {
        let data = &s["__inputs"];
        let dns = data.on("has_dns_matchers");
        let full = !s.list("fully_routed_ips").is_empty();
        for (key, include) in [
            ("source_ip_cidr", dns),
            ("excluded_source_ip_cidr", dns || full),
            (
                "fully_routed_ips",
                matches!(s.s("action").as_str(), "dns" | "bypass"),
            ),
        ] {
            if !include {
                continue;
            }
            let devices = &data["devices"][key];
            // The schema already separated addresses and MACs. Preserve
            // their per-kind order and deduplicate without copying keys.
            for (kind, output) in [("ips", &mut result.ips), ("macs", &mut result.macs)] {
                for address in devices.items(kind).iter().filter_map(Value::as_str) {
                    if seen.insert(address) {
                        output.push(address.into());
                    }
                }
            }
        }
    }
    result
}

fn add_ports(v: &mut Value, items: impl Iterator<Item = String>) {
    let mut ports = Vec::new();
    let mut ranges = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let entry = item.trim();
        if !seen.insert(entry.to_owned()) {
            continue;
        }
        let (lo, hi) = entry.split_once('-').unwrap_or((entry, entry));
        let parse = |s: &str| {
            s.trim()
                .parse::<u16>()
                .ok()
                .filter(|n| *n != 0 && s.trim().bytes().all(|b| b.is_ascii_digit()))
        };
        if let (Some(lo), Some(hi)) = (parse(lo), parse(hi)) {
            if lo < hi {
                ranges.push(format!("{lo}:{hi}"))
            } else if lo == hi && !ports.contains(&lo) {
                ports.push(lo);
            }
        }
    }
    if !ports.is_empty() {
        v["port"] = ports.into();
    }
    if !ranges.is_empty() {
        v["port_range"] = ranges.into();
    }
}

fn limit_types(rule: &mut Value) {
    if rule["type"] == "logical" {
        array(&mut rule["rules"]).push(json!({"query_type":["A","AAAA"]}));
    } else {
        rule["query_type"] = json!(["A", "AAAA"]);
    }
}

fn route_to(s: &Value, inbound: Value) -> Value {
    match s.s("action").as_str() {
        "block" => json!({"action":"reject","inbound":inbound}),
        "bypass" => json!({"action":"route","inbound":inbound,"outbound":"bypass-out"}),
        _ => json!({"action":"route","inbound":inbound,"outbound":out_tag(&s.s(".name"))}),
    }
}

struct Policy<'a> {
    s: &'a Value,
    excluded: Vec<Source<'a>>,
    domains: Value,
    sets: Sets,
    ttl: i64,
    server: String,
    dns_only: bool,
}

impl Generator<'_> {
    pub(super) fn source_dns_start(&mut self) {
        array(&mut self.cfg["dns"]["servers"])
            .push(json!({"type":"udp","tag":MASQ,"server":"127.0.0.1","server_port":53}));
    }

    pub(super) fn dns_server(&mut self, s: &Value) -> Result<()> {
        let dest = s.s("dns_detour_section");
        let detour = if s.on("dns_detour_enabled") && !dest.is_empty() {
            out_tag(&dest)
        } else {
            String::new()
        };
        let server = dns::server(
            &tag(&s.s(".name"), "dns-server"),
            &s.opt("dns_type", "udp"),
            &s.s("dns_server"),
            &detour,
            &Value::Null,
        )?;
        array(&mut self.cfg["dns"]["servers"]).push(server);
        Ok(())
    }

    fn emit_dns(&mut self, mut rule: Value) {
        if rule["server"] == FAKE {
            limit_types(&mut rule);
        }
        if rule.s("server").starts_with("native-dns-") {
            rule["disable_cache"] = true.into();
        }
        self.dns_rule(rule);
    }

    fn bypass_dns(&mut self, mut v: Value, ttl: i64) {
        if self.version.modern {
            let mut evaluate = v.clone();
            merge(&mut evaluate, &json!({"action":"evaluate","server":MASQ}));
            self.emit_dns(evaluate);
        }
        let mut check = json!({"ip_cidr":[FAKEIP_IPV4,FAKEIP_IPV6],"invert":true});
        if self.version.modern {
            set(&mut check, "match_response", true);
        }
        let mut filtered = json!({"type":"logical","mode":"and","rules":[v,check]});
        if self.version.modern {
            set(&mut filtered, "action", "respond");
        } else {
            merge(
                &mut filtered,
                &json!({"action":"route","server":MASQ,"rewrite_ttl":ttl}),
            );
        }
        self.emit_dns(filtered);
        merge(&mut v, &json!({"action":"route","server":MAIN}));
        limit_types(&mut v);
        set(&mut v, "rewrite_ttl", ttl);
        self.emit_dns(v);
    }

    fn section_dns(&mut self, p: &Policy, src: Source, mut rule: Value) {
        src.apply(&mut rule, true, true);
        rule = exclude(rule, &p.excluded);
        if p.s["action"] == "bypass" && !src.addresses.is_empty() {
            self.bypass_dns(rule, p.ttl);
        } else {
            merge(
                &mut rule,
                &json!({"action":"route","server":p.server,"rewrite_ttl":p.ttl}),
            );
            self.emit_dns(rule);
        }
    }

    fn dns_sets(&mut self, p: &Policy, src: Source) {
        if !p.sets.query.is_empty() {
            self.section_dns(p, src, json!({"rule_set":single(&p.sets.query)}));
        }
        if !p.sets.response.is_empty() {
            for (mut rule, action) in [
                (json!({}), json!({"action":"evaluate","server":MAIN})),
                (
                    json!({"rule_set":single(&p.sets.response),"match_response":true}),
                    json!({"action":"route","server":p.server,"rewrite_ttl":p.ttl}),
                ),
            ] {
                src.apply(&mut rule, true, true);
                let mut rule = exclude(rule, &p.excluded);
                merge(&mut rule, &action);
                self.emit_dns(rule);
            }
        }
    }

    fn routed(&mut self, mut rule: Value, p: &Policy, src: Source) {
        let name = p.s.s(".name");
        src.apply(&mut rule, false, false);
        add_ports(
            &mut rule,
            p.s.list("ports")
                .into_iter()
                .chain(strings(&p.s["__inputs"]["ports"])),
        );
        if let Some(options) = self.dpi.get(&name) {
            merge(&mut rule, options);
        }
        if p.s["action"] == "byedpi"
            || connection(&p.s.s("action")) && p.s.on("resolve_real_ip_for_routing")
        {
            if DOMAIN_KEYS
                .iter()
                .chain(["rule_set"].iter())
                .any(|&key| !rule[key].is_null())
            {
                let mut resolve = json!({});
                for key in [
                    "inbound",
                    "source_ip_cidr",
                    "source_mac_address",
                    "domain",
                    "domain_suffix",
                    "domain_keyword",
                    "domain_regex",
                    "rule_set",
                    "port",
                    "port_range",
                ] {
                    if !rule[key].is_null() {
                        resolve[key] = rule[key].clone();
                    }
                }
                merge(&mut resolve, &json!({"action":"resolve","server":MAIN}));
                self.route(exclude(resolve, &p.excluded));
            } else {
                eprintln!("Resolve real IP is enabled for '{name}', but no domain or rule-set matchers found");
            }
        }
        self.route(exclude(rule, &p.excluded));
    }

    fn route_variant(&mut self, p: &Policy, src: Source, cidrs: Value) {
        let s = p.s;
        let data = &s["__inputs"];
        let mut inline = route_to(s, json!(TPROXY));
        merge(&mut inline, &p.domains);
        let has_cidrs = !values(&cidrs).is_empty();
        if has_cidrs {
            inline["ip_cidr"] = cidrs;
        }
        let mut ports = json!({});
        add_ports(
            &mut ports,
            s.list("ports").into_iter().chain(strings(&data["ports"])),
        );
        if has_cidrs || p.domains != json!({}) || p.sets.route.is_empty() && ports != json!({}) {
            self.routed(inline, p, src);
        }
        if !p.sets.route.is_empty() {
            let mut rule = route_to(s, json!(TPROXY));
            rule["rule_set"] = single(&p.sets.route);
            self.routed(rule, p, src);
        }
        if data.items("community").contains(&json!("discord")) {
            let mut rule = route_to(s, json!(TPROXY));
            set(&mut rule, "network", "udp");
            rule["ip_cidr"] = self.settings["__shared_cidrs"].clone();
            add_ports(
                &mut rule,
                self.settings
                    .s("__voice_ports")
                    .split(',')
                    .map(str::to_owned),
            );
            src.apply(&mut rule, false, false);
            self.route(exclude(rule, &p.excluded));
        }
    }

    fn policy(&mut self, s: &mut Value, ttl: i64) -> Result<()> {
        // The last DNS rule can own the parsed lists. Route rules and
        // earlier source variants still need their own copies.
        let mut domains = json!({});
        let mut cidrs = s["__inputs"]
            .get_mut("ip_cidr")
            .map(Value::take)
            .unwrap_or_default();
        let input = &mut s["__inputs"]["domains"];
        for key in DOMAIN_KEYS {
            if !input.items(key).is_empty() {
                domains[key] = input[key].take();
            }
        }
        let name = s.s(".name");
        let data = &s["__inputs"];
        let devices = &data["devices"];
        for key in [
            "fully_routed_ips",
            "source_ip_cidr",
            "excluded_source_ip_cidr",
        ] {
            if let Some(bad) = devices[key].items("invalid_macs").first() {
                return Err(invalid(format!(
                    "Rule '{name}' has an invalid device MAC address '{}' in {key}",
                    text(bad)
                )));
            }
            if !devices[key].items("macs").is_empty() && !self.version.mac {
                return Err(invalid(format!("Rule '{name}' selects devices by MAC address, which needs sing-box 1.14 or later")));
            }
        }
        let dns_only = s["action"] == "dns";
        let native = s["dns_mode"] == "native";
        let server = if dns_only {
            tag(&name, "dns-server")
        } else if native {
            format!("native-dns-{name}")
        } else {
            FAKE.into()
        };
        let mut p = Policy {
            s,
            excluded: Source::variants(&devices["excluded_source_ip_cidr"]),
            domains,
            sets: self.sets(s, dns_only)?,
            ttl: if native { ttl.min(300) } else { ttl },
            server,
            dns_only,
        };
        let full = Source::variants(&devices["fully_routed_ips"]);
        for src in &full {
            if p.dns_only || s["action"] == "bypass" {
                self.section_dns(&p, *src, json!({}));
            }
            if !dns_only {
                let mut rule = route_to(s, json!(TPROXY));
                src.apply(&mut rule, false, true);
                if let Some(options) = self.dpi.get(&name) {
                    merge(&mut rule, options);
                }
                self.route(exclude(rule, &p.excluded));
            }
        }
        if native {
            let port = native_port(&name);
            array(&mut self.cfg["dns"]["servers"]).push(
                json!({"type":"udp","tag":p.server,"server":"127.0.0.44","server_port":port}),
            );
            if !data["tunnel"].is_object() {
                let mut tags = vec![];
                for (n, addr) in [(4, "127.0.0.1"), (6, "::1")] {
                    if n == 6 && !ipv6_available() {
                        continue;
                    }
                    let id = format!("native-{name}-{n}");
                    self.push("inbounds",json!({"type":"tproxy","tag":id,"listen":addr,"listen_port":port,"udp_fragment":true}));
                    tags.push(id);
                }
                self.route(route_to(s, json!(tags)));
            }
        }
        let mut sources = Source::variants(&devices["source_ip_cidr"]);
        if sources.is_empty() {
            sources.push(EMPTY)
        }
        let has_domains = p.domains != json!({});
        let mut sources = sources.into_iter();
        while let Some(src) = sources.next() {
            if !dns_only {
                // Only the earlier of the IP/MAC variants needs a copy.
                let ips = if sources.len() == 0 {
                    cidrs.take()
                } else {
                    cidrs.clone()
                };
                self.route_variant(&p, src, ips);
            }
            if has_domains {
                let rule = if sources.len() == 0 {
                    p.domains.take()
                } else {
                    p.domains.clone()
                };
                self.section_dns(&p, src, rule);
            }
            self.dns_sets(&p, src);
        }
        if dns_only
            && !has_domains
            && p.sets.query.is_empty()
            && p.sets.response.is_empty()
            && s.list("fully_routed_ips").is_empty()
        {
            return Err(invalid(format!(
                "DNS action '{name}' has no domain matchers"
            )));
        }
        Ok(())
    }

    pub(super) fn routes_and_proxies(
        &mut self,
        sections: Vec<Value>,
        sources: DnsSources,
    ) -> Result<()> {
        let ttl = self.settings.number("dns_rewrite_ttl", 60);
        if let Some(s) = sections.iter().find(|s| {
            connection(&s.s("action"))
                || matches!(s.s("action").as_str(), "byedpi" | "zapret" | "zapret2")
        }) {
            self.route(json!({"action":"route","inbound":TPROXY,"outbound":out_tag(&s.s(".name")),"domain":IP_TEST_DOMAIN}));
        }
        self.route(
            json!({"action":"route-options","domain":FAKEIP_TEST_DOMAIN,"override_port":8443}),
        );
        if sections.iter().any(|s| s["dns_mode"] == "native") {
            self.push("inbounds",json!({"type":"direct","tag":"native-resolver","listen":"127.0.0.43","listen_port":1605}));
            array(&mut self.cfg["dns"]["rules"]).insert(
                0,
                json!({"inbound":["native-resolver"],"action":"route","server":MAIN}),
            );
        }
        // Remember only the fields needed for the final inbounds. Drop each
        // section's parsed inputs as soon as its last route has been built.
        let targets = subscriptions_targets(&sections);
        let mut mixed = Vec::new();
        for mut section in sections {
            self.policy(&mut section, ttl)?;
            if section.on("mixed_proxy_enabled") {
                remove(&mut section, "__inputs");
                mixed.push(section);
            }
        }
        let DnsSources { ips, macs } = sources;
        for (key, mut addresses) in [("source_ip_cidr", ips), ("source_mac_address", macs)] {
            if !addresses.is_empty() {
                let mut rule = json!({"action":"route","server":MASQ,"rewrite_ttl":ttl,"inbound":["source-dns-in"]});
                rule[key] = if addresses.len() == 1 {
                    addresses.swap_remove(0)
                } else {
                    Value::Array(addresses)
                };
                self.emit_dns(rule);
            }
        }
        self.proxies(&mixed, &targets)
    }
}
