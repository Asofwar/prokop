use super::*;
use generator::dns::{host, port};
use std::collections::{BTreeMap, HashSet};
const IGNORE: [&str; 4] = [
    "auto_hwid",
    "hwid",
    "hide_urltest_group_outbounds",
    "hide_detour_outbounds",
];
const SCHEMA: &str = "config_version";
pub(super) const APPLIED: &str = "applied_migrations";

pub(in crate::router) fn version(value: &str) -> [u64; 3] {
    let mut fields = value.split('.');
    let mut result = [0; 3];
    for n in &mut result {
        let Some(v) = fields.next().and_then(decimal) else {
            return [0; 3];
        };
        *n = v
    }
    if fields.next().is_some() {
        [0; 3]
    } else {
        result
    }
}
fn http(link: &str, seen: &HashSet<String>) -> Option<Value> {
    let label = link
        .split_once('#')
        .map_or_else(String::new, |(_, s)| crate::links::decode(s, true));
    let link = crate::links::decode(link, true);
    let link = link.split('#').next()?;
    let (scheme, rest) = link.split_once("://")?;
    let tls = scheme.eq_ignore_ascii_case("https");
    let name = host(link);
    let number = port(link, 0);
    if !(tls || scheme.eq_ignore_ascii_case("http"))
        || name.is_empty()
        || !(1..=65535).contains(&number)
        || link.contains('?')
        || rest.split_once('/').is_some_and(|(_, s)| !s.is_empty())
    {
        return None;
    }
    let base = match label.trim() {
        "" => "http",
        s => s,
    };
    let tag = if seen.contains(base) {
        (1..100000)
            .map(|n| format!("{base}-{n}"))
            .find(|s| !seen.contains(s))
            .unwrap_or_else(|| format!("{base}-overflow"))
    } else {
        base.into()
    };
    let mut outbound = json!({"type":"http","tag":tag,"server":name,"server_port":number});
    if let Some((userinfo, _)) = rest.rsplit_once('@').filter(|(s, _)| !s.is_empty()) {
        let userinfo = crate::links::decode(userinfo, true);
        if let Some((name, pass)) = userinfo.split_once(':') {
            outbound["username"] = name.into();
            outbound["password"] = pass.into()
        } else {
            outbound["username"] = userinfo.into()
        }
    }
    if tls {
        outbound["tls"] = json!({"enabled":true})
    }
    Some(outbound)
}

fn move_state(value: &str) -> Option<String> {
    let old = "/etc/forkop";
    let mut out = String::new();
    let mut start = 0;
    for (pos, _) in value.match_indices(old) {
        let pre = &value[..pos];
        let after = &value[pos + old.len()..];
        if !(pre.is_empty()
            || pre.ends_with("file://")
            || pre.ends_with(|c: char| " \t\r\n=\"',;:".contains(c)))
            || !after.is_empty() && !after.starts_with(|c: char| "/ \t\r\n\"',;".contains(c))
        {
            continue;
        }
        out.push_str(&value[start..pos]);
        out.push_str("/etc/prokop");
        start = pos + old.len()
    }
    if start == 0 {
        return None;
    }
    out.push_str(&value[start..]);
    Some(out)
}
fn strip(settings: &Value) -> (Vec<&'static str>, Vec<&'static str>) {
    let mut warn = vec![];
    let mut delete = vec![];
    if settings.on("auto_user_agent") && !settings["user_agent"].is_null() {
        delete.push("user_agent")
    } else {
        let agent = settings.s("user_agent");
        let agent = agent.trim();
        if !agent.is_empty() && !agent.chars().any(char::is_control) {
            warn.push("user_agent")
        }
    }
    if !settings["auto_user_agent"].is_null() {
        delete.push("auto_user_agent")
    }
    for key in IGNORE {
        if settings[key].is_null() {
            continue;
        }
        let different = if key == "hwid" {
            !settings.s(key).trim().is_empty()
        } else {
            !settings.on(key)
        };
        if different {
            warn.push(key)
        }
        delete.push(key)
    }
    (warn, delete)
}
impl Model {
    pub fn apply(&mut self, source: &str) {
        if source == "podkop" {
            self.podkop = true;
            self.import()
        }
        let old = version(&self.s(0, SCHEMA));
        let mut ids = Vec::new();
        let mut seen = HashSet::new();
        for id in self.words(0, APPLIED) {
            if !id.is_empty() && seen.insert(id.clone()) {
                ids.push(id)
            }
        }
        let len = ids.len();
        for &id in IDS {
            if seen.contains(id) {
                continue;
            }
            match id {
                "interface_sections" if old <= [1, 0, 1] => {
                    for i in self.ids("section") {
                        self.interfaces(i)
                    }
                }
                "enable_component_checks" if old <= [1, 0, 1] => {
                    self.set(0, "component_update_check_enabled", "1")
                }
                "http_connection_urls" if old <= [1, 0, 4] => self.http_links(),
                "flintnet_urltest_default" => {
                    for i in self.ids("subscription_url") {
                        if host(&self.s(i, "url")).eq_ignore_ascii_case("sub.flintnet.pro") {
                            self.set(i, "include_urltest_groups", "0")
                        }
                    }
                }
                "retired_secondary_rulesets" | "retired_secondary_rulesets_v2" => self.retired(),
                "secondary_rulesets_mirror_v1" => self.direct(),
                "own_dependency_mirror_v1" | "fork_mirror_opt_in_v1" => self.mirrors(),
                "clash_api_secret_v1" if self.s(0, "yacd_secret_key").trim().is_empty() => {
                    let Ok(secret) = new_secret() else { continue };
                    self.set(0, "yacd_secret_key", secret)
                }
                "urltest_section_names_v1" => self.stable_names(),
                "vpn_guard_kill_switch_v1" => self.guard(),
                "output_network_interface_switch_v1"
                    if !self.s(0, "output_network_interface").is_empty()
                        && !self.rows[0].on("enable_output_network_interface") =>
                {
                    self.set(0, "enable_output_network_interface", "1")
                }
                "update_interval_minimum_v1" => self.intervals(),
                "subscription_ignored_options_v1" => self.subscriptions(),
                "prokop_state_paths_v1" => self.paths(),
                "client_dns_intercept_off_v1" => self.interception(),
                "subscription_max_nodes_v1" => {
                    for i in self.ids("subscription_url") {
                        self.default(i, "max_nodes", "0")
                    }
                }
                _ => (),
            }
            ids.push(id.into())
        }
        if len != ids.len() {
            self.set_list(0, APPLIED, ids)
        }
        if old <= [1, 0, 4] {
            self.set(0, SCHEMA, "1.0.5")
        }
    }
    fn http_links(&mut self) {
        for i in self.ids("section") {
            let existing = self.list(i, "outbound_jsons");
            let mut tags = existing
                .iter()
                .filter_map(|s| serde_json::from_str::<Value>(s).ok())
                .map(|v| v.s("tag").trim().to_string())
                .collect::<HashSet<_>>();
            let mut jsons = vec![];
            let mut keep = vec![];
            for link in self.list(i, "selector_proxy_links") {
                if let Some(out) = http(&link, &tags) {
                    tags.insert(out.s("tag"));
                    jsons.push(json_text(&out))
                } else {
                    keep.push(link)
                }
            }
            if !jsons.is_empty() {
                self.keep_list(i, "selector_proxy_links", keep);
                jsons.extend(existing);
                self.set_list(i, "outbound_jsons", jsons)
            }
        }
    }
    fn stable_names(&mut self) {
        let mut used = self
            .rows
            .iter()
            .map(|r| r.s(".name"))
            .collect::<HashSet<_>>();
        let mut created = 0;
        for i in self.ids("urltest") {
            let old = self.name(i);
            let hash = old.strip_prefix("cfg").filter(|s| {
                s.len() == 6
                    && s.bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            });
            if !self.created.contains(&old) && !self.rows[i].flag(".anonymous", hash.is_some()) {
                continue;
            }
            let base = if let Some(h) = hash {
                format!("ut_{h}")
            } else {
                created += 1;
                format!("ut_{created:06x}")
            };
            let mut name = base.clone();
            let mut suffix = 2;
            while !used.insert(name.clone()) {
                name = format!("{base}_{suffix}");
                suffix += 1
            }
            let parent = self.s(i, "section");
            let tag = out_tag(&format!("{parent}-urltest-{old}"));
            self.rename(i, name.clone());
            for id in self.ids("urltest_override") {
                if self.rows[id]["rule"] == parent && self.rows[id]["tag"] == tag {
                    self.set(id, "tag", out_tag(&format!("{parent}-urltest-{name}")))
                }
            }
        }
    }
    fn guard(&mut self) {
        if self.rows[0].on("vpn_fail_closed") {
            for i in self.ids("section") {
                if !matches!(self.s(i, "enabled").as_str(), "0" | "false" | "off" | "no")
                    && matches!(
                        self.rows[i].opt("action", "connection").as_str(),
                        "connection" | "vpn" | "proxy" | "outbound"
                    )
                {
                    self.set(i, "kill_switch", "1")
                }
            }
        }
        self.del(0, "vpn_fail_closed")
    }
    fn intervals(&mut self) {
        for key in ["update_interval", "component_update_check_interval"] {
            let value = self.s(0, key);
            let value = value.trim();
            if update_seconds(value).is_some_and(|s| s < 3600) {
                self.set(0, key, "1h");
                self.notices.push(json!({"code":"update_interval_raised","section":self.name(0),"values":[key],"from":value,"to":"1h"}))
            }
        }
    }
    fn interception(&mut self) {
        let value = self
            .s(0, "intercept_client_dns")
            .trim()
            .to_ascii_lowercase();
        if !matches!(value.as_str(), "" | "1" | "true" | "yes" | "on" | "auto") {
            return;
        }
        self.set(0, "intercept_client_dns", "0");
        if !self.podkop {
            self.notices.push(json!({"code":"client_dns_intercept_off","section":self.name(0),"values":["intercept_client_dns"],"from":if value.is_empty(){"1"}else{&value},"to":"0"}))
        }
    }
    fn paths(&mut self) {
        for i in self.all() {
            let keys = self.rows[i]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, _)| k.clone())
                .collect::<Vec<_>>();
            for key in keys {
                if key.starts_with('.') {
                    continue;
                }
                if self.rows[i][&key].is_array() {
                    let old = self.list(i, &key);
                    let new = old
                        .iter()
                        .map(|s| move_state(s).unwrap_or_else(|| s.clone()))
                        .collect::<Vec<_>>();
                    if old != new {
                        self.set_list(i, &key, new)
                    }
                } else if let Some(moved) = move_state(&self.s(i, &key)) {
                    self.set(i, &key, moved)
                }
            }
        }
    }
    fn subscriptions(&mut self) {
        let mut items = HashSet::new();
        let mut notes: BTreeMap<String, HashSet<&str>> = BTreeMap::new();
        for i in self.ids("subscription_url") {
            let parent = self.s(i, "section");
            items.insert((parent.clone(), self.s(i, "url")));
            let (keys, remove) = strip(&self.rows[i]);
            for key in remove {
                self.del(i, key)
            }
            notes.entry(parent).or_default().extend(keys)
        }
        for i in self.ids("section") {
            let raw = self.s(i, "subscription_url_settings");
            let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let mut changed = false;
            let parent = self.name(i);
            for (url, profile) in &mut map {
                if !profile.is_object() {
                    continue;
                }
                let (mut keys, drop) = strip(profile);
                for key in drop {
                    remove(profile, key);
                    changed = true
                }
                if items.contains(&(parent.clone(), url.clone())) {
                    keys.retain(|k| *k != "user_agent")
                }
                notes.entry(parent.clone()).or_default().extend(keys)
            }
            if changed {
                self.set(
                    i,
                    "subscription_url_settings",
                    json_text(&Value::Object(map)),
                )
            }
        }
        for (section, keys) in notes {
            if section.is_empty() {
                continue;
            }
            let values = IGNORE
                .iter()
                .copied()
                .filter(|v| keys.contains(v))
                .collect::<Vec<_>>();
            if !values.is_empty() {
                self.notices.push(json!({"code":"subscription_options_removed","section":section,"values":values}))
            }
            if !self.podkop && keys.contains("user_agent") {
                self.notices.push(json!({"code":"subscription_user_agent_in_effect","section":section,"values":["user_agent"]}))
            }
        }
    }
}
