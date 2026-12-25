//! Resolve named child sections first, falling back to the legacy JSON
//! maps only when the owner has no children of the corresponding type.
use super::*;
use std::collections::HashMap;

pub(super) const MAX_NODES: u64 = 500;
const URL: &str = "https://www.gstatic.com/generate_204";

// Legacy interface JSON treats false and numeric zero as unset. A
// string "0" explicitly disables an inherited flag. A list is never a
// scalar flag, even if its only element is "1".
fn connection_flag(s: &Value, key: &str, default: bool) -> bool {
    let v = &s[key];
    if v.is_null() || v == "" || v == false || v.as_f64() == Some(0.0) {
        default
    } else {
        !v.is_array() && !v.is_object() && yes(&text(v))
    }
}

type Index = HashMap<String, Vec<Value>>;
#[derive(Default)]
pub(super) struct Children {
    types: HashMap<&'static str, Index>,
}

impl Children {
    pub fn new(mut rows: impl FnMut(&str) -> Vec<Value>) -> Self {
        let mut index = Self::default();
        for kind in [
            "subscription_url",
            "section_interface",
            "urltest",
            "priority_group",
            "priority_level",
        ] {
            let key = if kind == "priority_level" {
                "group"
            } else {
                "section"
            };
            let owners = index.types.entry(kind).or_default();
            for item in rows(kind) {
                if !item.s(".name").is_empty() {
                    owners.entry(item.s(key)).or_default().push(item)
                }
            }
        }
        for items in index
            .types
            .get_mut("priority_level")
            .into_iter()
            .flat_map(|i| i.values_mut())
        {
            items.sort_by_cached_key(|s| {
                (
                    config::urltest::tolerance(&s.s("order")).unwrap_or_default(),
                    s.s(".name"),
                )
            });
        }
        index
    }
    fn get(&self, kind: &str, id: &str) -> &[Value] {
        self.types
            .get(kind)
            .and_then(|group| group.get(id))
            .map_or(&[], Vec::as_slice)
    }
}

use config::entries as list;

fn combined(s: &Value, key: &str, fallback: &str) -> Vec<String> {
    let result = list(&s[key]);
    if result.is_empty() {
        list(&s[fallback])
    } else {
        result
    }
}

pub(in crate::router) fn profile_map(s: &Value, k: &str) -> Value {
    match &s[k] {
        v @ Value::Object(_) => v.clone(),
        Value::String(raw) => serde_json::from_str(raw).unwrap_or_default(),
        _ => Value::Null,
    }
}

pub(in crate::router) struct Resolver {
    enabled: bool,
    kind: String,
    server: String,
}
impl Resolver {
    pub(in crate::router) fn new(item: &Value, owner: &Value) -> Self {
        let setting = |key, default| item.opt(key, &or_default(owner, key, default));
        let key = "domain_resolver_enabled";
        Self {
            enabled: connection_flag(item, key, connection_flag(owner, key, false)),
            kind: setting("domain_resolver_dns_type", "udp"),
            server: setting("domain_resolver_dns_server", "8.8.8.8"),
        }
    }
    pub(in crate::router) fn options(self) -> [(&'static str, String); 3] {
        [
            ("domain_resolver_enabled", bit(self.enabled).into()),
            ("domain_resolver_dns_type", self.kind),
            ("domain_resolver_dns_server", self.server),
        ]
    }
    fn view(&self, id: &str) -> Value {
        json!({"id":id,"enabled":self.enabled,"dns_type":self.kind,"dns_server":self.server})
    }
}

// Index only the first occurrence, exactly like the ordered UCI cursor.
// Read old JSON only when no matching children exist.
struct Profiles<'a> {
    rows: HashMap<&'a str, &'a Value>,
    owner: &'a Value,
    map: Value,
}
impl<'a> Profiles<'a> {
    fn new(rows: &'a [Value], owner: &'a Value, field: &str, map: &str) -> Self {
        let mut index = HashMap::with_capacity(rows.len());
        for row in rows {
            if let Some(key) = row[field].as_str().filter(|v| !v.is_empty()) {
                index.entry(key).or_insert(row);
            }
        }
        let map = if index.is_empty() {
            profile_map(owner, map)
        } else {
            Value::Null
        };
        Self {
            rows: index,
            owner,
            map,
        }
    }
    fn profile(&self, id: &str) -> (&Value, Option<&Value>) {
        match self.rows.get(id) {
            Some(row) => (*row, None),
            None => (&self.map[id], Some(self.owner)),
        }
    }
}

fn or_default(s: &Value, k: &str, default: &str) -> String {
    let v = s.s(k);
    if v.is_empty() {
        default.into()
    } else {
        v
    }
}

fn alias(s: &Value, k: &str, old: &str, default: &str) -> String {
    if s[k].is_null() {
        s.opt(old, default)
    } else {
        s.s(k)
    }
}

pub(super) struct Connections<'a> {
    pub urls: Vec<String>,
    pub jsons: Vec<String>,
    pub devices: Vec<String>,
    pub subscriptions: Vec<String>,
    children: &'a Children,
    section: &'a Value,
    id: String,
}

fn child_values(rows: &[Value], key: &str) -> Vec<String> {
    rows.iter()
        .map(|s| s.s(key))
        .filter(|s| !s.is_empty())
        .collect()
}

impl<'a> Connections<'a> {
    pub fn new(s: &'a Value, children: &'a Children) -> Self {
        let id = s.s(".name");
        let child = children.get("subscription_url", &id);
        let subscriptions = if child.is_empty() {
            s.list("subscription_urls")
        } else {
            child_values(child, "url")
        };
        let mut devices = child_values(children.get("section_interface", &id), "name");
        if devices.is_empty() {
            devices = combined(s, "interfaces", "interface")
        }
        Self {
            urls: s.list("selector_proxy_links"),
            jsons: combined(s, "outbound_jsons", "outbound_json"),
            devices,
            subscriptions,
            section: s,
            children,
            id,
        }
    }
    fn items(&self, kind: &str) -> &[Value] {
        self.children.get(kind, &self.id)
    }

    pub fn tunnel(&self) -> Value {
        let s = self.section;
        if s["dns_mode"] != "native"
            || !s.flag("enabled", true)
            || s.on("kill_switch")
            || s.on("outbound_detour_enabled")
            || !self.urls.is_empty()
            || !self.jsons.is_empty()
            || !self.subscriptions.is_empty()
            || s.on("urltest_enabled")
            || !self.items("urltest").is_empty()
            || !self.items("priority_group").is_empty()
        {
            return Value::Null;
        }
        let [dev] = self.devices.as_slice() else {
            return Value::Null;
        };
        if dev.len() > 15
            || !dev
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
            || !dev
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        {
            return Value::Null;
        }
        let id = dev.bytes().fold(0u32, |n, b| (n * 31 + b as u32) % 65536);
        json!({"dev":dev,"table":100000+id,"mark":format!("0x{:08x}",0x10000000+id)})
    }

    pub fn interfaces(&self) -> Value {
        let profiles = Profiles::new(
            self.items("section_interface"),
            self.section,
            "name",
            "interface_settings",
        );
        Value::Array(
            self.devices
                .iter()
                .map(|id| {
                    let (item, parent) = profiles.profile(id);
                    Resolver::new(item, parent.unwrap_or(&Value::Null)).view(id)
                })
                .collect(),
        )
    }

    pub fn sources(&self, state: bool, validation: bool) -> Value {
        let profiles = Profiles::new(
            self.items("subscription_url"),
            self.section,
            "url",
            "subscription_url_settings",
        );
        Value::Array(
            self.subscriptions
                .iter()
                .map(|id| {
                    let (item, parent) = profiles.profile(id);
                    source(id, item, parent, state, validation)
                })
                .collect(),
        )
    }

    pub fn urltests(&self) -> Value {
        let rows = self.items("urltest");
        if rows.is_empty() && self.section.on("urltest_enabled") {
            let legacy = profile_map(self.section, "urltest_settings");
            return Value::Array(vec![urltest(
                "urltest",
                &legacy["urltest"],
                Some(self.section),
            )]);
        }
        Value::Array(
            rows.iter()
                .map(|row| urltest(&row.s(".name"), row, None))
                .collect(),
        )
    }

    pub fn groups(&self) -> Value {
        Value::Array(self.items("priority_group").iter().map(|s|{
            let id=s.s(".name");
            let mut data=json!({"id":id,"display_name":s.opt("name",&id),"health_url":s.opt("health_url",URL),
                "active_check_interval":s.opt("active_check_interval","5s"),"check_timeout":s.opt("check_timeout","2s"),
                "fastest_check_interval":s.opt("fastest_check_interval","3m"),
                "recovery_check_interval":s.opt("recovery_check_interval","15s"),
                "recovery_success_threshold":s.opt("recovery_success_threshold","1")});
            for k in ["interrupt_exist_connections","payload_check","pick_fastest","pin_dashboard","switch_to_faster_same_priority"] {
                data[k]=connection_flag(s,k,matches!(k,"interrupt_exist_connections"|"pin_dashboard")).into()
            }
            data["levels"]=Value::Array(self.children.get("priority_level",&id).iter().map(|level|{
                let mut item=filters(&level.s(".name"),level,None,true);
                item["direct"]=level.on("direct").into();
                item["order"]=level.opt("order","0").into();
                item
            }).collect());
            data
        }).collect())
    }
}

fn header(raw: &str) -> Option<String> {
    if raw.len() > 1024 || raw.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    let (name, body) = raw.split_once(':')?;
    let (name, body) = (name.trim_ascii(), body.trim_ascii());
    if body.is_empty()
        || name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+.^_\x60|~-".contains(&b))
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "user-agent"
                | "x-hwid"
                | "x-device-os"
                | "x-device-model"
                | "x-ver-os"
                | "accept-language"
                | "x-device-locale"
                | "host"
                | "content-length"
                | "transfer-encoding"
                | "connection"
                | "proxy-authorization"
                | "te"
                | "upgrade"
                | "expect"
                | "cookie2"
        )
    {
        return None;
    }
    Some(format!("{name}: {body}"))
}

fn source(id: &str, s: &Value, legacy: Option<&Value>, state: bool, validation: bool) -> Value {
    let configured = s.s("user_agent");
    let agent = configured.trim_ascii();
    let auto =
        agent.is_empty() || agent.bytes().any(|b| b.is_ascii_control()) || s.on("auto_user_agent");
    let prefix = s.on("prefix_nodes");
    let max = s.s("max_nodes");
    let raw = max.trim_ascii();
    let max_nodes = decimal(raw)
        .filter(|&n| raw.len() <= 6 && n <= 100_000)
        .unwrap_or(MAX_NODES);
    let mut result = json!({
        "id":id,"download_section":if s.on("download_via_proxy_enabled"){s.s("download_via_proxy_section")}else{String::new()},
        "dashboard_metadata_enabled":connection_flag(s,"show_dashboard_metadata",true),
        "hide_detour_outbounds":true,"hide_urltest_group_outbounds":true,"hwid":"",
        "include_urltest_groups":connection_flag(s,"include_urltest_groups",true),"max_nodes":max_nodes,
        "node_prefix":if prefix{s.s("node_prefix").trim_ascii().to_owned()}else{String::new()},
        "user_agent":if auto{""}else{agent}
    });
    if state {
        let parent = legacy.unwrap_or(&Value::Null);
        let key = "subscription_update_enabled";
        result["update_enabled"] =
            connection_flag(s, key, connection_flag(parent, key, true)).into();
        let key = "subscription_update_interval";
        result["update_interval"] = s.opt(key, &or_default(parent, key, "4h")).into();
        result["auto_user_agent"] = auto.into();
        result["auto_hwid"] = true.into();
        result["prefix_nodes"] = prefix.into();
        let headers = if legacy.is_some() {
            vec![]
        } else {
            list(&s["headers"])
                .iter()
                .filter_map(|v| header(v))
                .take(16)
                .collect::<Vec<_>>()
        };
        result["headers"] = headers.into();
    }
    if validation {
        result["configured_user_agent"] = agent.into();
        result["max_nodes_option"] = raw.into();
    }
    result
}

fn urltest(id: &str, s: &Value, legacy: Option<&Value>) -> Value {
    let mut result = filters(id, s, legacy, false);
    for (key, default) in [
        ("testing_url", URL),
        ("check_interval", "3m"),
        ("tolerance", "50"),
    ] {
        let old = format!("urltest_{key}");
        result[key] = match legacy {
            Some(parent) => s.opt(&old, &or_default(parent, &old, default)),
            None => alias(s, key, &old, default),
        }
        .into();
    }
    result["idle_timeout"] = s.s("idle_timeout").into();
    for key in ["interrupt_exist_connections", "pin_dashboard"] {
        result[key] = connection_flag(s, key, true).into()
    }
    result
}

pub(in crate::router) fn filters(
    id: &str,
    s: &Value,
    legacy: Option<&Value>,
    level: bool,
) -> Value {
    let display = if level {
        s.opt("name", id)
    } else if legacy.is_some() {
        s.opt("display_name", "Fastest")
    } else {
        alias(s, "name", "display_name", id)
    };
    let mode = if level {
        s.opt("filter_mode", "include")
    } else if let Some(parent) = legacy {
        s.opt(
            "urltest_filter_mode",
            &or_default(parent, "urltest_filter_mode", "disabled"),
        )
    } else {
        alias(s, "filter_mode", "urltest_filter_mode", "disabled")
    };
    let key = "detect_server_country";
    let mut out = json!({"id":id,"filter_mode":mode,"display_name":display,
        "detect_server_country":s.opt(key,&or_default(legacy.unwrap_or(&Value::Null),key,"flag_emoji"))});
    for side in ["include", "exclude"] {
        for (field, alias) in [
            ("countries", "country"),
            ("outbounds", "server_name"),
            ("regex", "regex"),
        ] {
            let key = format!("{side}_{field}");
            let old = format!("urltest_{key}");
            let raw = if let Some(parent) = legacy {
                if s[&old].is_null() {
                    &parent[&old]
                } else {
                    &s[&old]
                }
            } else if level && side == "include" && !s[alias].is_null() {
                &s[alias]
            } else if !level && s[&key].is_null() {
                &s[&old]
            } else {
                &s[&key]
            };
            out[key] = list(raw).into();
        }
        let key = format!("{side}_proxy_parameters");
        out[&key] = (legacy.is_none() && s.on(&key)).into();
        for field in ["protocols", "transports", "securities"] {
            let key = format!("{side}_{field}");
            out[&key] = if legacy.is_none() {
                list(&s[&key]).into()
            } else {
                json!([])
            };
        }
    }
    out
}

#[test]
fn priority_fields_prefer_the_ui_value_and_accept_prior_configuration() {
    let current = json!({"country":["NL"],"server_name":["Alpha"],"regex":["^a"]});
    let prior =
        json!({"include_countries":["US"],"include_outbounds":["Beta"],"include_regex":["^b"]});
    let mut both = current.clone();
    both.as_object_mut()
        .unwrap()
        .extend(prior.as_object().unwrap().clone());
    for (options, want) in [
        (both, ["NL", "Alpha", "^a"]),
        (current, ["NL", "Alpha", "^a"]),
        (prior, ["US", "Beta", "^b"]),
    ] {
        let result = filters("one", &options, None, true);
        for (key, value) in ["include_countries", "include_outbounds", "include_regex"]
            .into_iter()
            .zip(want)
        {
            assert_eq!(result[key], json!([value]), "{key}");
        }
    }
    let result = filters("empty", &json!({}), None, true);
    assert_eq!(result["include_outbounds"], json!([]));
}
