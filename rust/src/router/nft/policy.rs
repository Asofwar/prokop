//! Section predicates and set names are shared by rendering, population,
//! live updates, reload signatures and the persistent kill switch.
use super::*;

pub(super) const SOURCE: &str = "source_ip_cidr";
pub(super) const EXCLUDED: &str = "excluded_source_ip_cidr";
pub(super) const FULL: &str = "fully_routed_ips";

pub(super) fn keep(s: &Value) -> bool {
    s.flag("enabled", true) && connection(&s.s("action")) && s.on("kill_switch")
}
pub(in crate::router) fn valid_iface(name: &str) -> bool {
    let base = name.strip_suffix('*').unwrap_or(name);
    name.len() <= 15
        && !base.is_empty()
        && !matches!(name, "." | "..")
        && base
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.@:+-".contains(&b))
}

pub(in crate::router) fn condition(raw: &Value, key: &str, kind: &str) -> String {
    let domain = raw.s("domain");
    let combined = if raw["domain"].is_array() || domain.is_empty() {
        raw.s("domain_suffix_text")
    } else {
        domain
    };
    input::condition(&[
        key,
        kind,
        &raw.s(&format!("{key}_text_mode")),
        &raw.s("conditions_text_mode"),
        &raw.s(&format!("{key}_text")),
        &raw.s(key),
        &combined,
        &raw.s("domain_suffix"),
    ])
}

pub(in crate::router) struct Rule<'a> {
    pub raw: &'a Value,
    pub data: &'a Value,
    pub prefix: String,
    pub action: &'a str,
    pub ports: String,
    pub targets: String,
    pub sources: String,
    pub exclude: String,
    pub full: bool,
    pub destination: bool,
    pub ips: bool,
    pub native: bool,
    pub discord: bool,
    pub tuples: bool,
    pub policy: &'static str,
}
impl<'a> Rule<'a> {
    pub fn new(raw: &'a Value) -> Self {
        let data = &raw["__inputs"];
        let condition = |key: &str, kind: &str| condition(raw, key, kind);
        let action = raw["action"].as_str().unwrap_or_default();
        let policy = match action {
            "bypass" => "bypass",
            "block" | "zapret" | "zapret2" | "byedpi" | "singbox_dpi" => "capture",
            a if connection(a) => "capture",
            _ => "",
        };
        let targets = condition("ip_cidr", "subnets");
        let tuples = !data.s("subnets").is_empty();
        let listed = !targets.is_empty() || tuples || !raw.s("domain_ip_lists").is_empty();
        let ips = listed
            || !data.s("community_nft").is_empty()
            || !raw.s("remote_subnet_lists").is_empty();
        let destination = listed
            || !data.items("community").is_empty()
            || !data.items("rule_sets").is_empty()
            || ["domain", "domain_suffix", "domain_keyword", "domain_regex"]
                .iter()
                .any(|key| {
                    !condition(
                        key,
                        if matches!(*key, "domain" | "domain_suffix") {
                            "domains"
                        } else {
                            "generic"
                        },
                    )
                    .is_empty()
                });
        Self {
            raw,
            data,
            action,
            prefix: format!("prokop_rule_{}", raw.s(".name")),
            policy,
            ports: input::ports(&raw.s("ports"), &raw.s("ports_text")),
            targets,
            ips,
            destination,
            sources: condition(SOURCE, "subnets"),
            exclude: condition(EXCLUDED, "subnets"),
            full: !raw.list(FULL).is_empty(),
            native: raw["dns_mode"] == "native",
            tuples,
            discord: data.items("community").iter().any(|v| v == "discord"),
        }
    }
    pub fn needs_sets(&self) -> bool {
        !self.policy.is_empty() && (self.native || self.full || self.ips || self.port_only())
    }
    pub fn port_only(&self) -> bool {
        !self.ports.is_empty() && !self.destination
    }
    pub fn set(&self, suffix: &str) -> String {
        format!("{}_{suffix}", self.prefix)
    }
    pub fn macs(&self, key: &str) -> Vec<String> {
        strings(&self.data["devices"][key]["macs"])
    }
    pub fn has_mac(&self, key: &str) -> bool {
        !self.data["devices"][key].items("macs").is_empty()
    }
    pub fn named(&self) -> String {
        self.raw.s(".name")
    }
}

pub(super) fn dns_sources(
    sections: &[Value],
    deferred: &HashSet<String>,
) -> (Vec<String>, Vec<String>) {
    let (mut ips, mut macs) = (Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    let mut add = |list: &mut Vec<String>, values: Vec<String>| {
        for v in values {
            if !v.is_empty() && seen.insert(v.clone()) {
                list.push(v);
            }
        }
    };
    for s in sections {
        if !s.flag("enabled", true) || deferred.contains(&s.s(".name")) {
            continue;
        }
        let r = Rule::new(s);
        let dns = r.data.on("has_dns_matchers");
        for (key, active) in [
            (SOURCE, dns),
            (EXCLUDED, dns || r.full),
            (FULL, matches!(r.action, "dns" | "bypass")),
        ] {
            if active {
                add(&mut ips, strings(&r.data["devices"][key]["ips"]));
                add(&mut macs, r.macs(key));
            }
        }
    }
    (ips, macs)
}

fn flag(b: bool) -> &'static str {
    if b {
        "1"
    } else {
        "0"
    }
}

pub(in crate::router) fn signature_body(snapshot: &Value, state: bool) -> String {
    let settings = &snapshot["settings"];
    let mut body = String::new();
    let mut add = |key: &str, v: &str| {
        body.push_str(&format!("[{key}]\n{v}\n"));
    };
    let alice = &settings["__alice"];
    if alice.on("enabled") {
        add("settings.alice_mode_enabled", "1");
        for key in ["list_mode", "ips", "macs", "interfaces"] {
            add(&format!("settings.alice_{key}"), &alice.s(key));
        }
    }
    if settings.on("gaming_enabled") {
        add("settings.gaming_enabled", "1");
        add("settings.gaming_ips", &settings.s("gaming_ips"));
        add("settings.gaming_section", &settings.s("gaming_section"));
    }
    add(
        "settings.source_network_interfaces",
        &settings.opt("source_network_interfaces", "br-lan"),
    );
    add("settings.exclude_ntp", flag(settings.on("exclude_ntp")));
    add(
        "settings.intercept_client_dns",
        flag(settings.on("__intercept")),
    );
    let excluded = &settings["__excluded"];
    let exclude = excluded
        .list("v4")
        .into_iter()
        .chain(excluded.list("v6"))
        .collect::<Vec<_>>();
    add("settings.intercept_client_dns_exclude", &exclude.join(","));
    let first = yes(settings.s("nfqws_first_packets").trim());
    if first {
        add("settings.nfqws_first_packets", "1");
    }
    for s in snapshot.items("sections") {
        if !s.flag("enabled", true) || s.s(".name").is_empty() {
            continue;
        }
        let r = Rule::new(s);
        let prefix = format!("rule.{}.", r.named());
        let mut field = |key: &str, value: &str| add(&format!("{prefix}{key}"), value);
        field("action", r.action);
        if r.native {
            field("native", &r.data.s("native_signature"));
        }
        if first && r.data["limits"].is_object() {
            field("queue_limits", &r.data.s("limit_description"));
        }
        if r.action != "dns" {
            field("ip_cidr", &r.targets);
        }
        field(SOURCE, &r.sources);
        for key in [SOURCE, EXCLUDED] {
            if r.has_mac(key) {
                field(&format!("{key}.mac"), &r.macs(key).join(","));
            }
        }
        if !r.exclude.is_empty() {
            field(EXCLUDED, &r.exclude);
        }
        field("source_aware_dns", flag(r.data.on("has_dns_matchers")));
        if r.action != "dns" {
            field("ports", &r.ports);
        }
        field(FULL, &s.s(FULL));
        if r.action == "dns" {
            continue;
        }
        field("community_subnet_lists", &r.data.s("community_nft"));
        field("remote_subnet_lists", &s.s("remote_subnet_lists"));
        field("rule_set_with_subnets", &r.data.s("subnets"));
        field("domain_ip_lists", &s.s("domain_ip_lists"));
        if state
            && connection(r.action)
            && !r.data.items("sources").is_empty()
            && s.on("kill_switch")
        {
            field("deferred_rejected", "1");
        }
    }
    body
}
