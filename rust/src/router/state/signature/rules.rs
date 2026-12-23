use super::*;

fn interfaces(d: &Value) -> String {
    let entries = d
        .items("interfaces")
        .iter()
        .map(|i| {
            json!({
                "name":i["id"],
                "domain_resolver_enabled":bit(i.on("enabled")),
                "domain_resolver_dns_type":i["dns_type"],
                "domain_resolver_dns_server":i["dns_server"]
            })
        })
        .collect();
    json_text(&Value::Array(entries))
}

fn selected(e: &Value, fields: &str) -> Value {
    let mut result = json!({});
    for key in fields.split_ascii_whitespace() {
        result[key] = match key {
            "interrupt_exist_connections"
            | "direct"
            | "pin_dashboard"
            | "pick_fastest"
            | "switch_to_faster_same_priority" => bit(e.on(key)).into(),
            _ => e[key].clone(),
        };
    }
    result
}
fn filters(item: &mut Value, entry: &Value) {
    for key in [
        "filter_mode",
        "detect_server_country",
        "include_countries",
        "include_outbounds",
        "include_regex",
        "exclude_countries",
        "exclude_outbounds",
        "exclude_regex",
    ] {
        item[key] = entry[key].clone();
    }
}
fn tests(d: &Value) -> String {
    let entries=d.items("urltests").iter().map(|e|{
        let mut item=selected(e,"id display_name check_interval tolerance testing_url idle_timeout interrupt_exist_connections pin_dashboard");
        filters(&mut item,e);
        item
    }).collect();
    json_text(&Value::Array(entries))
}
fn groups(d: &Value) -> String {
    let entries=d.items("groups").iter().map(|g|{
        let mut item=selected(g,"id display_name health_url active_check_interval check_timeout recovery_check_interval pick_fastest switch_to_faster_same_priority fastest_check_interval interrupt_exist_connections pin_dashboard");
        item["levels"]=Value::Array(g.items("levels").iter().map(|e|{
            let mut level=selected(e,"id display_name order direct");filters(&mut level,e);level
        }).collect());
        if g.on("payload_check"){item["payload_check"]="1".into();}
        let threshold = g.opt("recovery_success_threshold", "1");
        if threshold != "1" { item["recovery_success_threshold"] = threshold.into(); }
        item
    }).collect();
    json_text(&Value::Array(entries))
}
impl Fields<'_> {
    fn mixed(&mut self) {
        if self.flag("mixed_proxy_enabled") {
            self.keys("mixed_proxy_port");
            if self.flag("mixed_proxy_auth_enabled") {
                self.keys("mixed_proxy_username mixed_proxy_password");
            }
        }
    }
    fn connections(&mut self, max: &str) {
        let s = self.source;
        let d = &s["__inputs"];
        self.add("connection_urls", json_text(&d["urls"]));
        self.add("subscription_urls", subscriptions(s, max));
        self.add("interfaces", interfaces(d));
        self.keys("outbound_jsons");
        self.add("legacy_interface", s.s("interface"));
        self.add("legacy_outbound_json", s.s("outbound_json"));
        self.add("urltests", tests(d));
        self.add("priority_groups", groups(d));
        if s.on("pin_guard") {
            self.add("pin_guard", "1");
        }
        if s["dns_mode"] == "native" {
            self.add("dns_mode", d.s("native_signature"));
        }
        if !d.items("privacy").is_empty() {
            self.add("ai_privacy", d.list("privacy").join(","));
        }
        if !s.s("scenario_group").is_empty() {
            self.keys("scenario_group");
        }
        if s.on("node_probe") {
            self.add("node_probe", "1");
        }
        let mode = s.s("app_check").trim().to_ascii_lowercase();
        if matches!(mode.as_str(), "observe" | "enforce") {
            self.add("app_check", mode);
            self.keys("app_check_url app_check_expect app_check_min_bytes app_check_max_time");
            if s.s("app_check_stable") == "1" {
                self.keys("app_check_stable app_check_failures app_check_recovery app_check_interval app_check_hold app_check_quarantine app_check_switches app_check_max_bytes");
            }
        }
        self.flag("urltest_enabled");
        self.add(
            "detect_server_country",
            if s["detect_server_country"] == "country_is" {
                "country_is"
            } else {
                "flag_emoji"
            },
        );
        self.add("urltest_check_interval", interval(s, false));
        self.option("urltest_tolerance", "50");
        self.option(
            "urltest_testing_url",
            "https://www.gstatic.com/generate_204",
        );
        self.option("urltest_filter_mode", "disabled");
        self.keys("urltest_exclude_countries urltest_include_countries urltest_exclude_outbounds urltest_exclude_regex urltest_include_outbounds urltest_include_regex");
        self.add("subscription_update_interval", interval(s, true));
        if self.flag("outbound_detour_enabled") {
            self.keys("outbound_detour_section");
        }
        self.mixed();
        self.flag("resolve_real_ip_for_routing");
        if !d.items("sources").is_empty() && s.on("kill_switch") {
            self.add("deferred_rejected", "1");
        }
    }
    fn dns_detour(&mut self) {
        if self.flag("dns_detour_enabled") {
            self.keys("dns_detour_section");
        }
    }
    fn matchers(&mut self, dns: bool) {
        let s = self.source;
        let d = &s["__inputs"];
        for (key, kind) in [
            ("domain", "domains"),
            ("domain_suffix", "domains"),
            ("domain_keyword", "generic"),
            ("domain_regex", "generic"),
        ] {
            self.condition(key, kind);
        }
        if !dns {
            self.condition("ip_cidr", "subnets");
        }
        self.condition("source_ip_cidr", "subnets");
        for key in ["source_ip_cidr", "excluded_source_ip_cidr"] {
            let macs = d["devices"][key].list("macs");
            if !macs.is_empty() {
                self.add(&format!("{key}.mac"), macs.join(","));
            }
        }
        let excluded = nft::condition(s, "excluded_source_ip_cidr", "subnets");
        if !excluded.is_empty() {
            self.add("excluded_source_ip_cidr", excluded);
        }
        if !dns {
            self.add("ports", nft::ports(&s.s("ports"), &s.s("ports_text")));
        }
        self.keys("fully_routed_ips");
        self.add("community_lists", d.s("community"));
        self.add("rule_set", d.s("rule_sets"));
        if !dns {
            self.add("rule_set_with_subnets", d.s("subnets"));
        }
        self.keys("domain_ip_lists");
    }
    fn resolvers(&mut self, key: &str) {
        let items = if self.source[key].is_array() {
            self.source.list(key)
        } else {
            let raw = self.source.s(key);
            if raw.trim().is_empty() {
                vec!["77.88.8.8".to_owned()]
            } else {
                raw.split_ascii_whitespace().map(str::to_owned).collect()
            }
        };
        for item in items {
            self.add(key, item);
        }
    }
    fn settings(&mut self, sections: &[Value], mwan: bool) {
        let s = self.source;
        let alice = &s["__alice"];
        if alice.on("enabled") {
            self.add("alice_mode_enabled", "1");
            for k in ["list_mode", "ips", "macs", "interfaces"] {
                self.add(&format!("alice_{k}"), alice.s(k));
            }
        }
        if s.on("gaming_enabled") {
            self.add("gaming_enabled", "1");
            self.keys("gaming_ips gaming_section");
        }
        self.option("dns_type", "udp");
        if s.on("dns_mtls_enabled") {
            self.keys(
                "dns_mtls_enabled dns_mtls_host dns_mtls_client_certificate dns_mtls_client_key",
            );
        }
        self.option("dns_strategy", "prefer_ipv4");
        self.resolvers("dns_server");
        self.resolvers("bootstrap_dns_server");
        self.option("dns_check_interval", "10s");
        self.option("dns_recovery_check_interval", "60s");
        self.option("dns_check_timeout", "2s");
        self.option("dns_failover_failure_threshold", "3");
        // Keep the legacy signature when the new setting is omitted or at its default.
        if s.opt("dns_recovery_success_threshold", "1") != "1" {
            self.keys("dns_recovery_success_threshold");
        }
        self.dns_detour();
        self.option("dns_rewrite_ttl", "60");
        self.add(
            "output_network_interface",
            if s.on("enable_output_network_interface") {
                s.s("output_network_interface")
            } else {
                String::new()
            },
        );
        self.add("disable_quic", bit(s.flag("disable_quic", true)));
        if has_remote_rulesets(sections) {
            self.add("update_interval", update(s, false));
        }
        self.option("cache_path", "/tmp/sing-box/cache.db");
        self.keys("config_path");
        self.flag("subscription_hot_update");
        self.option("log_level", "warn");
        self.keys("service_listen_address");
        self.flag("direct_proxy_enabled");
        self.option("direct_proxy_port", "2080");
        self.body.add("runtime.mwan3_active", bit(mwan));
        if self.flag("enable_yacd") {
            self.flag("enable_yacd_wan_access");
        }
        self.add("yacd_secret_key", s.s("yacd_secret_key").trim());
        let lists = self.flag("download_lists_via_proxy");
        let components = self.flag("download_components_via_proxy");
        if lists {
            self.keys("download_lists_via_proxy_section");
        }
        if components {
            self.keys("download_components_via_proxy_section");
        }
        if s.on("notify_enabled") && s.on("notify_via_proxy") {
            self.keys("notify_via_proxy_section");
        }
    }
}

pub(super) fn sing_box(data: &Value) -> String {
    let mut body = Body::default();
    let sections = data.items("sections");
    body.fields("settings", &data["settings"])
        .settings(sections, data.on("mwan"));
    let mut index = 0;
    for s in sections
        .iter()
        .filter(|s| enabled(s) && !s.s("action").is_empty())
    {
        let mut f = body.fields(&format!("rule.{}", s.s(".name")), s);
        f.keys("action");
        let action = s.s("action");
        match action.as_str(){
            a if connection(a)=>f.connections(&data.s("max_nodes")),
            "byedpi"=>{index+=1;f.add("byedpi_index",index.to_string());f.mixed();f.add("resolve_real_ip_for_routing","1");}
            "zapret"|"zapret2"=>f.mixed(),
            "singbox_dpi"=>f.keys("singbox_dpi_fragment singbox_dpi_fragment_fallback_delay singbox_dpi_spoof_sni singbox_dpi_spoof_method"),
            "dns"=>{f.option("dns_type","udp");f.keys("dns_server");f.dns_detour();}
            _=>{}
        }
        f.matchers(action == "dns");
    }
    body.0
}
