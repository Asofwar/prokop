use super::*;
use std::collections::HashSet;
impl Model {
    fn or(&self, i: usize, key: &str, default: &str) -> String {
        let value = self.s(i, key);
        if value.is_empty() {
            default.into()
        } else {
            value
        }
    }
    pub(super) fn interfaces(&mut self, i: usize) {
        let owner = self.name(i);
        let defaults = [
            (
                "domain_resolver_enabled",
                bit(self.rows[i].on("domain_resolver_enabled")).to_owned(),
            ),
            (
                "domain_resolver_dns_type",
                self.or(i, "domain_resolver_dns_type", "udp"),
            ),
            (
                "domain_resolver_dns_server",
                self.or(i, "domain_resolver_dns_server", "8.8.8.8"),
            ),
        ];
        let mut seen = HashSet::new();
        for child in self.ids("section_interface") {
            let name = self.s(child, "name");
            if self.s(child, "section") != owner || name.is_empty() || !seen.insert(name) {
                continue;
            }
            for (k, v) in &defaults {
                self.default(child, k, v)
            }
        }
        let mut names = self.list(i, "interfaces");
        names.push(self.s(i, "interface"));
        for name in names {
            if name.is_empty() || !seen.insert(name.clone()) {
                continue;
            }
            let child = self.child(i, "section_interface");
            self.set(child, "name", name);
            for (k, v) in &defaults {
                self.set(child, k, v)
            }
        }
        self.delete_keys(
            i,
            &[
                "interface",
                "interfaces",
                "interface_settings",
                "domain_resolver_enabled",
                "domain_resolver_dns_type",
                "domain_resolver_dns_server",
            ],
        )
    }
    fn urls(&mut self, i: usize) {
        let enabled = self.rows[i].flag("subscription_update_enabled", true);
        let interval = if enabled {
            self.or(i, "subscription_update_interval", "1h")
        } else {
            String::new()
        };
        let mut seen = HashSet::new();
        for value in self.words(i, "subscription_urls") {
            let entry = value.trim();
            let (url, user) = entry
                .rsplit_once(" | ")
                .map(|(a, b)| (a.trim(), b.trim()))
                .filter(|(a, b)| !a.is_empty() && !b.is_empty())
                .unwrap_or((entry, ""));
            if url.is_empty() || !seen.insert(url.to_string()) {
                continue;
            }
            let id = self.child(i, "subscription_url");
            self.set(id, "url", url);
            self.set(id, "subscription_update_enabled", bit(enabled));
            self.set(id, "subscription_update_interval", &interval);
            if !user.is_empty() {
                self.set(id, "user_agent", user)
            }
            self.set(id, "show_dashboard_metadata", "1");
            self.set(id, "prefix_nodes", "0");
            self.set(id, "include_urltest_groups", "1");
        }
        self.delete_keys(i, &["subscription_urls", "subscription_url_settings"])
    }
    fn test(&mut self, i: usize) {
        if self.rows[i].on("urltest_enabled") {
            let child = self.child(i, "urltest");
            self.set(child, "name", "Fastest");
            for (key, def) in [
                ("check_interval", "3m"),
                ("tolerance", "50"),
                ("testing_url", probe::DEFAULT_URL),
                ("filter_mode", "disabled"),
            ] {
                self.set(child, key, self.or(i, &format!("urltest_{key}"), def))
            }
            self.set(
                child,
                "detect_server_country",
                if self.rows[i]["detect_server_country"] == "country_is" {
                    "country_is"
                } else {
                    "flag_emoji"
                },
            );
            self.set(child, "interrupt_exist_connections", "1");
            self.set(child, "pin_dashboard", "1");
            let interval = self.s(child, "check_interval");
            let idle = self.tables["defaults"].s("urltest_default_idle_timeout");
            if update_seconds(&interval)
                .zip(update_seconds(&idle))
                .is_some_and(|(n, base)| n > base)
            {
                self.set(child, "idle_timeout", interval)
            }
            for key in [
                "include_countries",
                "include_outbounds",
                "include_regex",
                "exclude_countries",
                "exclude_outbounds",
                "exclude_regex",
            ] {
                let vals = self.list(i, &format!("urltest_{key}"));
                if !vals.is_empty() {
                    self.set_list(child, key, vals)
                }
            }
        }
        self.drop_test(i);
        self.del(i, "urltest_settings")
    }
    fn outbound(&mut self, i: usize, kind: &str) {
        let raw = self.s(i, "outbound_json");
        if let Ok(mut out @ Value::Object(_)) = serde_json::from_str::<Value>(&raw) {
            let detour = self.s(i, "outbound_detour_section");
            if kind == "outbound"
                && self.rows[i].on("outbound_detour_enabled")
                && !detour.is_empty()
            {
                if out.s("detour").is_empty() {
                    out["detour"] = out_tag(&detour).into()
                }
                self.set(i, "outbound_json", json_text(&out));
                self.delete_keys(i, &["outbound_detour_enabled", "outbound_detour_section"])
            }
            if out.s("tag").trim().is_empty() {
                let other = self.list(i, "outbound_jsons");
                let tags = other
                    .iter()
                    .filter_map(|v| serde_json::from_str::<Value>(v).ok())
                    .map(|v| v.s("tag").trim().to_string())
                    .collect::<HashSet<_>>();
                let base = out_tag(&format!("{}-json-{}", self.name(i), other.len() + 1));
                let mut name = base.clone();
                let mut suffix = 1;
                while tags.contains(&name) {
                    name = format!("{base}-{suffix}");
                    suffix += 1
                }
                out["tag"] = name.into();
                self.set(i, "outbound_json", json_text(&out))
            }
        }
        let old = self.list(i, "outbound_json");
        for s in &old {
            self.add(i, "outbound_jsons", s)
        }
        if !old.is_empty() {
            self.del(i, "outbound_json")
        }
    }
    fn proxy(&mut self, i: usize, kind: &str) {
        match kind {
            "url" => {
                let raw = self.s(i, "proxy_string").replace('\r', "");
                let mut moved = false;
                for link in raw
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.starts_with("//"))
                {
                    self.add(i, "selector_proxy_links", link);
                    moved = true
                }
                if moved {
                    self.del(i, "proxy_string")
                }
            }
            "urltest" => {
                for link in self.words(i, "urltest_proxy_links") {
                    self.add(i, "selector_proxy_links", &link)
                }
                self.del(i, "urltest_proxy_links")
            }
            "subscription" => {
                let mut url = self.s(i, "subscription_url");
                if !url.is_empty() {
                    let agent = self.s(i, "subscription_user_agent");
                    if !agent.is_empty() {
                        url.push_str(" | ");
                        url.push_str(&agent)
                    }
                    self.add(i, "subscription_urls", &url);
                    self.delete_keys(i, &["subscription_url", "subscription_user_agent"]);
                    self.forget(i)
                }
                self.forget(i)
            }
            _ => (),
        }
        if matches!(kind, "urltest" | "subscription") {
            if self.s(i, "urltest_check_interval_disabled") == "1" {
                self.set(i, "urltest_enabled", "0")
            } else {
                self.default(i, "urltest_enabled", "1")
            }
        } else if matches!(kind, "url" | "selector") {
            self.default(i, "urltest_enabled", "0")
        }
        if kind == "subscription" {
            if self.s(i, "subscription_update_interval_disabled") == "1" {
                self.set(i, "subscription_update_enabled", "0")
            } else {
                self.default(i, "subscription_update_enabled", "1")
            }
        }
        self.delete_keys(
            i,
            &[
                "urltest_check_interval_disabled",
                "subscription_update_interval_disabled",
                "proxy_config_type",
            ],
        )
    }
    pub(super) fn forget(&mut self, i: usize) {
        let name = self.name(i);
        if name.is_empty() || name.contains('/') || name.contains("..") {
            return;
        }
        let tmp = env_or("TMP_SUBSCRIPTION_FOLDER", "/tmp/sing-box/subscriptions");
        let suffixes = ["json", "url", "user_agent"];
        for ext in suffixes {
            self.removed.push(format!("{tmp}/{name}.{ext}"))
        }
        for (env, base) in [
            ("PROKOP_SUBSCRIPTION_METADATA_DIR", "subscription-metadata"),
            ("PROKOP_SUBSCRIPTION_LINKS_DIR", "subscription-links"),
            ("PROKOP_OUTBOUND_METADATA_DIR", "outbound-metadata"),
            ("PROKOP_SECTION_CACHE_DIR", "section-cache"),
        ] {
            self.removed
                .push(format!("{}/{name}.json", runtime_file(env, base)))
        }
        for ext in suffixes {
            self.removed
                .push(format!("{tmp}/{name}-subscription-*.{ext}"))
        }
    }
    pub(super) fn connection(&mut self, i: usize, kind: &str) {
        if [
            "exclude_countries",
            "include_countries",
            "exclude_outbounds",
            "exclude_regex",
        ]
        .iter()
        .any(|s| self.has(i, &format!("urltest_{s}")))
        {
            self.default(i, "urltest_filter_mode", "exclude")
        }
        if matches!(self.s(i, "detect_server_country").as_str(), "0" | "1") {
            if self.rows[i].on("urltest_enabled")
                && matches!(
                    self.s(i, "urltest_filter_mode").as_str(),
                    "exclude" | "include" | "mixed"
                )
            {
                self.set(i, "detect_server_country", "flag_emoji")
            } else {
                self.del(i, "detect_server_country")
            }
        }
        if kind == "proxy" {
            self.proxy(i, &self.s(i, "proxy_config_type"))
        } else {
            self.drop_proxy(i)
        }
        self.urls(i);
        self.test(i);
        self.interfaces(i);
        self.outbound(i, kind);
        self.delete_keys(
            i,
            &[
                "subscription_update_enabled",
                "subscription_update_interval",
                "enable_udp_over_tcp",
            ],
        )
    }
}
