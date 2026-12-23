//! Hash inputs are an on-disk contract, including order, blank defaults,
//! json-c whitespace, and omission of optional fields on older releases.
use super::*;
use std::collections::BTreeMap;
mod rules;

fn load(router: &Router, fixture: Option<&str>) -> Result<Value> {
    let mut data = router.data("network", json!({"state":true,"fixture":fixture}))?;
    if fixture.is_none() {
        data["mwan"] = json!(validation::mwan_active(data.items("mwan_interfaces")));
    }
    Ok(data)
}

fn remote(values: &str) -> bool {
    values
        .split_ascii_whitespace()
        .any(|v| v.starts_with("https://") || v.starts_with("http://"))
}
pub(in crate::router) fn community(name: &str) -> bool {
    matches!(
        name,
        "twitter"
            | "meta"
            | "telegram"
            | "cloudflare"
            | "hetzner"
            | "ovh"
            | "digitalocean"
            | "cloudfront"
            | "discord"
            | "roblox"
    )
}
fn has_remote_rulesets(sections: &[Value]) -> bool {
    sections.iter().any(|s| {
        let d = &s["__inputs"];
        s.flag("enabled", true)
            && (!d.items("community").is_empty()
                || remote(&d.s("rule_sets"))
                || remote(&d.s("subnets")))
    })
}
pub(in crate::router) fn list_source(s: &Value, nft: bool) -> bool {
    if !s.flag("enabled", true) {
        return false;
    }
    let ips = remote(&s.s("domain_ip_lists"));
    if s["action"] == "dns" {
        return !nft && ips;
    }
    let d = &s["__inputs"];
    ips || !d.s("community_nft").is_empty()
        || !d.s("subnets").is_empty()
        || !s.s("remote_subnet_lists").is_empty()
        || (!nft && !s.s("remote_domain_lists").is_empty())
}
fn has_items(s: &Value, key: &str) -> bool {
    s.flag("enabled", true) && connection(&s.s("action")) && !s["__inputs"].items(key).is_empty()
}
pub(in crate::router) fn update(settings: &Value, components: bool) -> String {
    let (switch, interval) = if components {
        (
            "component_update_check_enabled",
            "component_update_check_interval",
        )
    } else {
        ("list_update_enabled", "update_interval")
    };
    if !settings.flag(switch, !components) {
        return String::new();
    }
    let value = settings.s(interval);
    if value.is_empty() {
        "1d".into()
    } else {
        value
    }
}
pub(in crate::router) fn interval(s: &Value, subscription: bool) -> String {
    let (key, field, fallback) = if subscription {
        ("sources", "update_interval", "4h")
    } else {
        ("urltests", "check_interval", "3m")
    };
    let mut result = String::new();
    let mut shortest = 0.;
    for entry in s["__inputs"].items(key) {
        if subscription && !entry.on("update_enabled") {
            continue;
        }
        let mut value = entry.s(field);
        if value.is_empty() {
            value = fallback.into();
        }
        let secs = duration(&value)
            .filter(|n| *n > 0. && value.ends_with(['s', 'm', 'h', 'd']))
            .map(f64::round);
        if result.is_empty() || secs.is_some_and(|n| shortest == 0. || n < shortest) {
            result = value;
            shortest = secs.unwrap_or_default();
        }
    }
    result
}
fn enabled(s: &Value) -> bool {
    !s.s(".name").is_empty() && s.flag("enabled", true)
}
fn urltests(sections: &[Value]) -> String {
    sections
        .iter()
        .filter(|s| has_items(s, "urltests"))
        .map(|s| s.s(".name"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn subscriptions(s: &Value, max: &str) -> String {
    let mut result = Vec::new();
    for e in s["__inputs"].items("sources") {
        let mut fields = json!({
            "url":e["id"],
            "subscription_update_enabled":bit(e.on("update_enabled")),
            "subscription_update_interval":e["update_interval"],
            "download_via_proxy_section":e["download_section"],
            "auto_user_agent":bit(e.on("auto_user_agent")),
            "user_agent":e["user_agent"],
            "auto_hwid":bit(e.on("auto_hwid")),
            "hwid":e["hwid"],
            "show_dashboard_metadata":bit(e.on("dashboard_metadata_enabled")),
            "prefix_nodes":bit(e.on("prefix_nodes")),
            "node_prefix":e["node_prefix"],
            "include_urltest_groups":bit(e.on("include_urltest_groups")),
            "hide_urltest_group_outbounds":bit(e.on("hide_urltest_group_outbounds")),
            "hide_detour_outbounds":bit(e.on("hide_detour_outbounds"))
        });
        if !e.items("headers").is_empty() {
            fields["headers"] = e["headers"].clone();
        }
        if e.s("max_nodes") != max {
            fields["max_nodes"] = e.s("max_nodes").into();
        }
        result.push(fields);
    }
    json_text(&Value::Array(result))
}

#[derive(Default)]
struct Body(String);
impl Body {
    fn add(&mut self, key: &str, value: impl AsRef<str>) {
        self.0.push('[');
        self.0.push_str(key);
        self.0.push_str("]\n");
        self.0.push_str(value.as_ref());
        self.0.push('\n');
    }
    fn fields<'a>(&'a mut self, prefix: &str, source: &'a Value) -> Fields<'a> {
        Fields {
            body: self,
            prefix: format!("{prefix}."),
            source,
        }
    }
    fn lists(&mut self, s: &Value) {
        if !enabled(s) {
            return;
        }
        let mut f = self.fields(&format!("lists.{}", s.s(".name")), s);
        let d = &s["__inputs"];
        f.add("community_lists", d.s("community"));
        f.keys("remote_domain_lists remote_subnet_lists");
        f.add("rule_set", d.s("rule_sets"));
        f.add("rule_set_with_subnets", d.s("subnets"));
        f.keys("domain_ip_lists");
    }
}
struct Fields<'a> {
    body: &'a mut Body,
    prefix: String,
    source: &'a Value,
}
impl Fields<'_> {
    fn add(&mut self, key: &str, value: impl AsRef<str>) {
        self.body.add(&format!("{}{key}", self.prefix), value);
    }
    fn keys(&mut self, keys: &str) {
        for k in keys.split_ascii_whitespace() {
            self.add(k, self.source.s(k));
        }
    }
    fn option(&mut self, key: &str, default: &str) {
        self.add(key, self.source.opt(key, default));
    }
    fn flag(&mut self, key: &str) -> bool {
        let yes = self.source.on(key);
        self.add(key, bit(yes));
        yes
    }
    fn condition(&mut self, key: &str, kind: &str) {
        self.add(key, nft::condition(self.source, key, kind));
    }
}

fn trigger(s: &Value) -> String {
    let mut body = Body::default();
    let mut f = body.fields("settings", s);
    if f.flag("enable_badwan_interface_monitoring") {
        f.keys("badwan_monitored_interfaces");
        f.option("badwan_reload_delay", "2000");
    }
    body.0
}
fn dns(data: &Value) -> String {
    let mut body = Body::default();
    let native: Vec<_> = data
        .items("sections")
        .iter()
        .filter(|s| s["dns_mode"] == "native" && s.flag("enabled", true))
        .map(|s| json!([s[".name"], s.on("kill_switch")]))
        .collect();
    if !native.is_empty() {
        body.0 = json_text(&Value::Array(native));
    }
    body.add(
        "settings.dont_touch_dhcp",
        bit(data["settings"].on("dont_touch_dhcp")),
    );
    body.fields("dhcp.@dnsmasq[0]", &data["dnsmasq"])
        .keys("server noresolv cachesize prokop_server prokop_noresolv prokop_cachesize");
    body.add("dhcp.prokop.present", bit(data.on("legacy")));
    body.0
}
fn cron(data: &Value) -> String {
    let mut body = Body::default();
    body.add("settings.update_interval", update(&data["settings"], false));
    body.add(
        "settings.component_update_check_interval",
        update(&data["settings"], true),
    );
    let sections = data.items("sections");
    for s in sections {
        body.lists(s);
    }
    for s in sections.iter().filter(|s| has_items(s, "sources")) {
        let mut f = body.fields(&format!("subscription.{}", s.s(".name")), s);
        f.add("subscription_urls", subscriptions(s, &data.s("max_nodes")));
        f.add("subscription_update_interval", interval(s, true));
    }
    body.0
}
fn lists(sections: &[Value]) -> String {
    let mut body = Body::default();
    let sorted: BTreeMap<_, _> = sections.iter().map(|s| (s.s(".name"), s)).collect();
    for s in sorted.values() {
        body.lists(s);
    }
    body.0
}
fn provider(sections: &[Value], action: &str, queue: bool) -> String {
    let mut body = Body::default();
    for (index, s) in sections
        .iter()
        .filter(|s| enabled(s) && s["action"] == action)
        .enumerate()
    {
        let name = s.s(".name");
        if queue {
            body.add(&format!("{action}_queue.section"), name);
            continue;
        }
        let mut f = body.fields(&format!("{action}.{name}"), s);
        let d = &s["__inputs"];
        let (option, key) = match action {
            "byedpi" => ("byedpi_cmd_opts", "BYEDPI_DEFAULT_CMD_OPTS"),
            "zapret" => ("nfqws_opt", "ZAPRET_DEFAULT_NFQWS_OPT"),
            _ => ("nfqws2_opt", "ZAPRET2_DEFAULT_NFQWS2_OPT"),
        };
        if action == "byedpi" {
            f.add("index", (index + 1).to_string());
        }
        f.add(
            option,
            providers::validation::normalize(&s.s(option), &env_or(key, "")),
        );
        if action == "byedpi" {
            continue;
        }
        f.condition("domain", "domains");
        f.condition("domain_suffix", "domains");
        f.add("community_lists", d.s("community"));
        f.add("rule_set", d.s("rule_sets"));
        f.add("rule_set_with_subnets", d.s("subnets"));
        f.keys("domain_ip_lists");
        f.option("user_domain_list_type", "disabled");
        f.keys("local_domain_lists remote_domain_lists");
        f.add(
            "user_domains",
            match s.s("user_domain_list_type").as_str() {
                "dynamic" => s.s("user_domains"),
                "text" => s.s("user_domains_text"),
                _ => String::new(),
            },
        );
    }
    body.0
}

fn signature(data: &Value, key: &str) -> Result<String> {
    let sections = data.items("sections");
    Ok(match key {
        "service_trigger_signature" => trigger(&data["settings"]),
        "dnsmasq_signature" => dns(data),
        "sing_box_signature" => rules::sing_box(data),
        "nft_signature" => nft::signature_body(data, true),
        "zapret_queue_signature" => provider(sections, "zapret", true),
        "zapret_runtime_signature" => provider(sections, "zapret", false),
        "zapret2_queue_signature" => provider(sections, "zapret2", true),
        "zapret2_runtime_signature" => provider(sections, "zapret2", false),
        "byedpi_runtime_signature" => provider(sections, "byedpi", false),
        "list_signature" => lists(sections),
        "cron_signature" => cron(data),
        _ => return Err(failed()),
    })
}

pub(in crate::router) fn list_signature(router: &Router) -> Result<String> {
    hash_data(&lists(load(router, None)?.items("sections")))
}

pub(super) fn snapshot(router: &Router, fixture: Option<&str>, format: &str) -> Result<Value> {
    let data = load(router, fixture)?;
    let mut result = json!({"format":format});
    for key in FIELDS.iter().filter(|k| k.ends_with("_signature")) {
        result[*key] = hash_data(&signature(&data, key)?)?.into();
    }
    result["urltest_enabled_sections"] = urltests(data.items("sections")).into();
    result["dont_touch_dhcp"] = bit(data["settings"].on("dont_touch_dhcp")).into();
    Ok(result)
}

pub(super) fn handles(mode: &str) -> bool {
    [
        "has-",
        "rule-has-",
        "list-",
        "filter-community-",
        "community-service-",
        "settings-",
        "dont-touch-",
        "remote-ruleset-",
        "subscription-update-",
        "urltest-",
    ]
    .iter()
    .any(|p| mode.starts_with(p))
        || mode.contains("-signature")
}
pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let a = arg(args, 1);
    let b = arg(args, 2);
    let mode = arg(args, 0);
    let fixture = mode.strip_suffix("-fixture");
    let name = fixture.unwrap_or(mode);
    let ok = match name {
        "list-has-remote-references" | "list-has-remote-sing-box-rulesets" => remote(a),
        "community-service-has-subnet-list" => community(a),
        "filter-community-subnet-lists" => {
            println!(
                "{}",
                a.split_ascii_whitespace()
                    .filter(|n| community(n))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            true
        }
        "rule-has-list-update-source" | "rule-has-nft-list-update-source" => {
            let nft = name == "rule-has-nft-list-update-source";
            let n = if nft { 4 } else { 5 };
            let matches = arg(args, 3).split_ascii_whitespace().any(community);
            list_source(
                &json!({"enabled":a,"action":b,"__inputs":{"community_nft":if matches{"1"}else{""},"subnets":arg(args,n+1)},
                "remote_domain_lists":arg(args,4),"remote_subnet_lists":arg(args,n),"domain_ip_lists":arg(args,n+2)}),
                nft,
            )
        }
        "rule-has-subscription-update-source" => yes(a) && !b.is_empty(),
        _ => {
            let data = load(router, fixture.map(|_| a))?;
            let s = &data["settings"];
            let sections = data.items("sections");
            let result = match name {
                "dont-touch-dhcp" => bit(s.on("dont_touch_dhcp")).into(),
                "settings-update-interval" => update(s, false),
                "remote-ruleset-update-interval" => {
                    let val = update(s, false);
                    if val.is_empty() {
                        a.into()
                    } else {
                        val
                    }
                }
                "subscription-update-interval" | "urltest-check-interval" => {
                    let target = if fixture.is_some() { b } else { a };
                    sections
                        .iter()
                        .find(|r| r[".name"] == target)
                        .map(|r| interval(r, name.starts_with("subscription")))
                        .unwrap_or_default()
                }
                "urltest-enabled-sections" => urltests(sections),
                "has-remote-sing-box-ruleset-sources" => {
                    return Ok(u8::from(!has_remote_rulesets(sections)))
                }
                "has-list-update-sources" | "has-nft-list-update-sources" => {
                    return Ok(u8::from(
                        !sections
                            .iter()
                            .any(|r| list_source(r, name.contains("-nft-"))),
                    ))
                }
                "has-subscription-update-sources" => {
                    return Ok(u8::from(!sections.iter().any(|r| {
                        has_items(r, "sources") && !interval(r, true).is_empty()
                    })))
                }
                _ => {
                    let key = name
                        .trim_end_matches("-body")
                        .replace('-', "_")
                        .replace("list_update_signature", "list_signature");
                    let raw = signature(&data, &key)?;
                    if name.ends_with("-body") {
                        print!("{raw}");
                        return Ok(0);
                    }
                    hash_data(&raw)?
                }
            };
            println!("{result}");
            true
        }
    };
    Ok(u8::from(!ok))
}
