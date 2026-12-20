use super::*;
use std::collections::HashSet;

fn source(row: &Value) -> (String, &'static str) {
    let action = row.s("action");
    let kind = row.s("proxy_config_type");
    let connection = row.s("connection_type");
    let proxy = matches!(
        kind.as_str(),
        "url" | "selector" | "urltest" | "subscription"
    );
    let interface = !row.s("interface").is_empty();
    let outbound = !row.s("outbound_json").is_empty();
    let source = if action == "vpn" || connection == "vpn" || kind == "interface" {
        "interface"
    } else if action == "outbound" || kind == "outbound" {
        "outbound"
    } else if action == "proxy" || connection == "proxy" || proxy {
        "proxy"
    } else if interface {
        "interface"
    } else if outbound {
        "outbound"
    } else {
        "proxy"
    };
    let new = match action.as_str() {
        "proxy" | "vpn" | "outbound" => "connection",
        "direct" => "bypass",
        "" => match connection.as_str() {
            "proxy" | "vpn" => "connection",
            "block" => "block",
            "exclusion" => "bypass",
            _ if proxy
                || matches!(kind.as_str(), "interface" | "outbound")
                || outbound
                || interface
                || !row.s("selector_proxy_links").is_empty()
                || !row.s("subscription_urls").is_empty() =>
            {
                "connection"
            }
            _ => "",
        },
        other => other,
    };
    (new.into(), source)
}
fn split(raw: &str, domain: bool) -> Vec<String> {
    let mut out = vec![];
    for line in raw.lines() {
        let data = line
            .split("//")
            .next()
            .unwrap_or_default()
            .split('#')
            .next()
            .unwrap_or_default();
        for item in data.split(|c| c == ',' || domain && c == ' ') {
            let item = item.replace('\r', "");
            let item = item.trim();
            if !item.is_empty() {
                out.push(item.into())
            }
        }
    }
    out
}
fn condition(s: &Value, key: &str, domain: bool) -> Vec<String> {
    let current = s.list(key);
    if !current.is_empty()
        && s.number("conditions_text_mode", 0) != 1
        && s.number(&format!("{key}_text_mode"), 0) != 1
    {
        return current;
    }
    let items = split(&s.s(&format!("{key}_text")), domain);
    if !domain {
        return items;
    }
    items
        .iter()
        .filter_map(|s| crate::domain::suffix(s))
        .collect()
}
impl Model {
    pub(super) fn delete_keys(&mut self, i: usize, keys: &[&str]) {
        for k in keys {
            self.del(i, k)
        }
    }
    pub(super) fn drop_test(&mut self, i: usize) {
        for k in self.tables.list("urltest") {
            self.del(i, &k)
        }
    }
    pub(super) fn drop_proxy(&mut self, i: usize) {
        self.delete_keys(
            i,
            &[
                "proxy_config_type",
                "proxy_string",
                "urltest_proxy_links",
                "subscription_url",
                "subscription_user_agent",
                "urltest_check_interval_disabled",
                "subscription_update_interval_disabled",
            ],
        )
    }
    fn conditions(&mut self, i: usize) {
        let mut all = self.words(i, "domain_suffix");
        all.extend(split(&self.s(i, "domain_suffix_text"), true));
        for (key, prefix) in [
            ("domain", "full:"),
            ("domain_keyword", "keyword:"),
            ("domain_regex", "regex:"),
        ] {
            for item in condition(&self.rows[i], key, key == "domain") {
                let value = item.trim();
                let prefixed = value.split_once(':').is_some_and(|(s, _)| {
                    matches!(
                        s.to_ascii_lowercase().as_str(),
                        "full" | "keyword" | "regex"
                    )
                });
                all.push(if prefixed {
                    value.into()
                } else {
                    format!("{prefix}{value}")
                })
            }
        }
        let mut seen = HashSet::new();
        all.retain(|v| !v.is_empty() && seen.insert(v.clone()));
        if all.is_empty() {
            self.del(i, "domain")
        } else {
            self.set(i, "domain", all.join("\n"))
        }
        self.delete_keys(
            i,
            &[
                "domain_suffix",
                "domain_suffix_text",
                "domain_suffix_text_mode",
                "domain_keyword",
                "domain_regex",
                "domain_text",
                "domain_keyword_text",
                "domain_regex_text",
                "domain_text_mode",
                "domain_keyword_text_mode",
                "domain_regex_text_mode",
            ],
        );
        let subnets = condition(&self.rows[i], "ip_cidr", false);
        if !subnets.is_empty() {
            self.set(i, "ip_cidr", subnets.join("\n"))
        } else if self.rows[i]["ip_cidr"].is_array() {
            self.del(i, "ip_cidr")
        }
        self.delete_keys(i, &["ip_cidr_text", "ip_cidr_text_mode"])
    }
    fn rulesets(&mut self, i: usize) {
        for key in ["community_lists", "rule_set", "rule_set_with_subnets"] {
            let mut seen = HashSet::new();
            let mut vals = self.list(i, key);
            vals.retain(|s| !s.is_empty() && seen.insert(s.clone()));
            self.keep_list(i, key, vals)
        }
        self.del(i, "rule_set_settings")
    }
    fn rule(&mut self, i: usize, converted: bool) {
        let (action, kind) = source(&self.rows[i]);
        let subscriptions = !self.s(i, "subscription_urls").is_empty();
        if !action.is_empty() {
            self.set(i, "action", &action)
        }
        self.delete_keys(
            i,
            &[
                "connection_type",
                "subscription_group_by_countries",
                "group_by_countries",
                "subscription_detect_server_countries",
            ],
        );
        if action == "connection" {
            self.connection(i, kind);
            if converted && subscriptions {
                self.forget(i)
            }
        } else {
            if matches!(
                action.as_str(),
                "block" | "bypass" | "zapret" | "zapret2" | "byedpi" | "singbox_dpi"
            ) {
                self.drop_proxy(i)
            }
            self.drop_test(i)
        }
        let cmd = self.s(i, "cmd_opts");
        if !cmd.is_empty() {
            if self.s(i, "byedpi_cmd_opts").is_empty() {
                self.set(i, "byedpi_cmd_opts", cmd)
            }
            self.del(i, "cmd_opts")
        }
        if action == "zapret"
            && !self.s(i, "nfqws_opt").is_empty()
            && self.rows[i]["nfqws_opt"]
                == self.tables["defaults"]["zapret_legacy_default_nfqws_opt"]
        {
            self.set(
                i,
                "nfqws_opt",
                self.tables["defaults"].s("zapret_default_nfqws_opt"),
            )
        }
        self.conditions(i)
    }
    fn downloads(&mut self) {
        let target = self.s(0, "download_lists_via_proxy_section");
        if self.rows[0].on("download_subscriptions_via_proxy") && !target.is_empty() {
            for i in self.ids("subscription_url") {
                let id = self.s(i, "section");
                if id.is_empty() || id == target {
                    continue;
                }
                self.set(i, "download_via_proxy_enabled", "1");
                self.set(i, "download_via_proxy_section", &target)
            }
        }
        self.del(0, "download_subscriptions_via_proxy");
        let lists = self.rows[0].on("download_lists_via_proxy");
        let components = self.rows[0].flag("download_components_via_proxy", lists);
        self.set(0, "download_lists_via_proxy", bit(lists));
        if !lists {
            self.del(0, "download_lists_via_proxy_section")
        }
        self.set(0, "download_components_via_proxy", bit(components));
        if !components {
            self.del(0, "download_components_via_proxy_section")
        } else if self
            .s(0, "download_components_via_proxy_section")
            .is_empty()
            && !target.is_empty()
        {
            self.set(0, "download_components_via_proxy_section", target)
        }
    }
    pub(super) fn import(&mut self) {
        self.del(0, "routing_excluded_ips");
        for key in ["dns_server", "bootstrap_dns_server"] {
            if !self.has(0, key) || self.rows[0][key].is_array() {
                continue;
            }
            let v = self.s(0, key).trim().to_string();
            let values = if v.is_empty() { vec![] } else { vec![v] };
            self.ops
                .push(json!({"op":"set_list","section":self.name(0),"option":key,"values":values}));
            self.rows[0][key] = json!(values)
        }
        let interval = !self.s(0, "update_interval").is_empty();
        let configured = self.has(0, "list_update_enabled");
        self.default(0, "list_update_enabled", bit(interval));
        if !interval && (!configured || self.rows[0].on("list_update_enabled")) {
            self.set(0, "update_interval", "1d")
        }
        for i in self.ids("rule") {
            self.kind(i, "section");
            self.rule(i, true)
        }
        for i in self.ids("section") {
            self.rule(i, false);
            self.rulesets(i)
        }
        for i in self.ids("rule") {
            self.rulesets(i)
        }
        self.convert_rules();
        self.downloads();
    }
}
