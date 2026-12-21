use super::*;

fn port(s: &Value, key: &str, default: &str, kind: &str) -> Result<u16> {
    let v = s.opt(key, default);
    v.parse::<u16>()
        .ok()
        .filter(|n| *n > 0 && v.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| invalid(format!("{kind} proxy port is invalid")))
}

impl Generator<'_> {
    fn mixed(&mut self, name: &str, port: i64, outbound: &str) {
        self.push(
            "inbounds",
            json!({"type":"mixed","tag":name,"listen":"127.0.0.1","listen_port":port}),
        );
        self.route(json!({"action":"route","inbound":name,"outbound":outbound}));
    }

    pub(super) fn bootstrap(
        &mut self,
        stage: &str,
        targets: &[String],
        deferred: &HashSet<&str>,
    ) -> Result<()> {
        let present: HashSet<_> = self
            .cfg
            .items("outbounds")
            .iter()
            .chain(self.cfg.items("endpoints"))
            .map(|v| v.s("tag"))
            .collect();
        self.cfg["inbounds"] = json!([]);
        self.cfg["route"]["rules"] = json!([]);
        self.cfg["route"]["rule_set"] = json!([]);
        self.cfg["dns"]["rules"] = json!([]);
        self.cfg["services"] = json!([]);
        self.cfg["experimental"] = json!({});
        self.cfg["log"] = json!({"disabled":false,"level":"info","timestamp":false});
        let base = env_or("SB_SERVICE_MIXED_INBOUND_PORT", "4534")
            .parse::<i64>()
            .unwrap_or(0);
        if stage == "subscriptions" {
            for (i, target) in targets.iter().enumerate() {
                let out = out_tag(target);
                if deferred.contains(target.as_str()) || !present.contains(&out) {
                    continue;
                }
                let port = base + 2 + i as i64;
                if port <= 0 {
                    return Err(invalid(
                        "subscription download proxy port could not be resolved",
                    ));
                }
                self.mixed(
                    &tag(&format!("service-subscription-{target}"), "in"),
                    port,
                    &out,
                );
            }
            if self.cfg.items("inbounds").is_empty() {
                return Err(invalid(
                    "no rule a subscription downloads through has an outbound",
                ));
            }
        } else {
            let out = out_tag(&download(self.settings, "lists"));
            if !present.contains(&out) {
                return Err(invalid(
                    "the rule lists are downloaded through has no outbound",
                ));
            }
            self.mixed("service-mixed-in", base, &out);
        }
        Ok(())
    }

    pub(super) fn direct_proxy(&mut self) -> Result<()> {
        if !self.settings.on("direct_proxy_enabled") {
            return Ok(());
        }
        if self.address.is_empty() {
            return Err(invalid("direct proxy listen address is not set"));
        }
        let port = port(self.settings, "direct_proxy_port", "2080", "direct")?;
        self.push("inbounds",json!({"type":"mixed","tag":"direct-proxy-in","listen":self.address,"listen_port":port}));
        self.push(
            "outbounds",
            json!({"type":"direct","tag":"direct-proxy-out","routing_mark":OUTBOUND_MARK}),
        );
        self.route(
            json!({"action":"route","inbound":"direct-proxy-in","outbound":"direct-proxy-out"}),
        );
        Ok(())
    }

    pub(super) fn proxies(&mut self, sections: &[Value]) -> Result<()> {
        let s = self.settings;
        for (purpose, name, port) in [
            ("lists", "service-mixed-in", 4534),
            ("components", "service-components-in", 4535),
        ] {
            let target = download(s, purpose);
            if !target.is_empty() {
                self.mixed(name, port, &out_tag(&target))
            } else if s.on(&format!("download_{purpose}_via_proxy")) {
                return Err(invalid(format!(
                    "download {purpose} via proxy section is not set"
                )));
            }
        }
        for (i, target) in subscriptions_targets(sections).iter().enumerate() {
            self.mixed(
                &tag(&format!("service-subscription-{target}"), "in"),
                4536 + i as i64,
                &out_tag(target),
            );
        }
        if s.on("notify_enabled") && s.on("notify_via_proxy") {
            let name = s.s("notify_via_proxy_section");
            let out = out_tag(&name);
            if !name.is_empty() && self.cfg.items("outbounds").iter().any(|v| v["tag"] == out) {
                self.mixed("service-notify-in", 4533, &out);
            }
        }
        for (inbound, tag, port) in std::mem::take(&mut self.priority_probes)
            .into_iter()
            .chain(std::mem::take(&mut self.node_probes))
        {
            self.mixed(&inbound, port, &tag);
        }
        for section in sections {
            if !section.on("mixed_proxy_enabled") {
                continue;
            }
            let action = section.s("action");
            if !connection(&action) && !matches!(action.as_str(), "byedpi" | "zapret" | "zapret2") {
                return Err(invalid(format!(
                    "mixed proxy inbound is not supported for action {action}"
                )));
            }
            let port = port(section, "mixed_proxy_port", "", "mixed")?;
            if self.address.is_empty() {
                return Err(invalid("mixed proxy listen address is not set"));
            }
            let name = section.s(".name");
            let inbound = tag(&format!("{name}-mixed"), "in");
            let mut item =
                json!({"type":"mixed","tag":inbound,"listen":self.address,"listen_port":port});
            if section.on("mixed_proxy_auth_enabled") {
                let user = section.s("mixed_proxy_username");
                let pass = section.s("mixed_proxy_password");
                if user.is_empty() || pass.is_empty() {
                    return Err(invalid(
                        "mixed proxy authentication is enabled but username or password is empty",
                    ));
                }
                item["users"] = json!([{"username":user,"password":pass}]);
            }
            self.push("inbounds", item);
            self.route(json!({"action":"route","inbound":inbound,"outbound":out_tag(&name)}));
        }
        Ok(())
    }
}
