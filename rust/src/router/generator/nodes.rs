use super::*;
use crate::links::{self, Node};

pub(super) struct Pool {
    pub state: Value,
    pub visible: Vec<String>,
    pub candidates: Vec<String>,
}

impl Pool {
    fn new(name: &str) -> Self {
        let version = crate::router::subscriptions::runtime_format();
        Self {
            state: json!({"version":version,"section":name,"links":{},
                "outboundMetadata":{"names":{},"filterNames":{},"countries":{},"protocols":{},"transports":{},"securities":{},"descriptions":{},"insecure":{}},
                "servers":{},"urltestCandidateTags":[],"urltestGroups":{},"priorityGroups":{},"subscriptionMetadata":[],"subscriptionNotices":[]}),
            visible: vec![],
            candidates: vec![],
        }
    }

    pub fn remember(&mut self, v: &Value, display: &str) {
        let id = v.s("tag");
        let m = &mut self.state["outboundMetadata"];
        m["names"][&id] = display.into();
        let protocol = v.s("type").to_ascii_lowercase();
        if !protocol.is_empty() {
            m["protocols"][&id] = protocol.into();
        }
        let transport = v["transport"].s("type").to_ascii_lowercase();
        m["transports"][&id] = match transport.as_str() {
            "" | "raw" => "tcp",
            "h2" => "http",
            s => s,
        }
        .into();
        let tls = &v["tls"];
        let enabled = tls.is_object() && tls["enabled"] != false;
        let security = if !enabled {
            "none"
        } else if tls["reality"].is_object() && tls["reality"]["enabled"] != false {
            "reality"
        } else {
            "tls"
        };
        m["securities"][&id] = security.into();
        if enabled && tls["insecure"] == true {
            m["insecure"][&id] = true.into();
        }
        let server = v.s("server");
        if !server.is_empty() {
            self.state["servers"][&id] = server.into();
        }
    }

    pub fn remember_group(&mut self, v: &Value, display: &str) {
        if v["type"] != "urltest" {
            return;
        }
        let name = v.s("tag");
        let mut group = json!({"displayName":if display.is_empty(){name.as_str()}else{display},"outbounds":v.items("outbounds")});
        for key in [
            "url",
            "interval",
            "tolerance",
            "idle_timeout",
            "interrupt_exist_connections",
        ] {
            if !v[key].is_null() {
                group[key] = v[key].clone();
            }
        }
        self.state["urltestGroups"][name] = group;
    }

    fn aliases(&mut self) {
        fn placeholder(v: &str) -> bool {
            let mut parts = v.split('-');
            parts.next() == Some("proxy")
                && parts.all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        }
        let mut by_server = HashMap::new();
        if let Some(servers) = self.state["servers"].as_object() {
            for (name, server) in servers {
                if !placeholder(name) {
                    by_server
                        .entry(text(server))
                        .or_insert_with(|| name.clone());
                }
            }
        }
        let mut aliases = json!({});
        for group in self.state["urltestGroups"]
            .as_object()
            .into_iter()
            .flat_map(|g| g.values())
        {
            for member in strings(&group["outbounds"]) {
                if !placeholder(&member) {
                    continue;
                }
                if let Some(other) = by_server.get(&self.state["servers"].s(&member)) {
                    aliases[member] = other.clone().into();
                }
            }
        }
        let m = &mut self.state["outboundMetadata"];
        for (tag, profile) in aliases.as_object().into_iter().flatten() {
            let Some(profile) = profile.as_str() else {
                continue;
            };
            for key in ["names", "countries", "descriptions"] {
                if !m[key][profile].is_null() {
                    m[key][tag] = m[key][profile].clone();
                }
            }
            if m["names"].s(tag).is_empty() {
                m["names"][tag] = profile.into();
            }
        }
        m["aliases"] = aliases;
    }
}

pub(super) fn leaf(v: &Value) -> bool {
    !matches!(
        v.s("type").to_ascii_lowercase().as_str(),
        "selector" | "urltest" | "dns" | "block"
    )
}

fn extract_fragment(link: &str) -> String {
    link.split_once('#')
        .map(|(_, s)| links::decode(s, true))
        .unwrap_or_default()
}

pub(in crate::router) fn privacy_node(v: &Value) -> bool {
    match v.s("type").as_str() {
        "selector" | "urltest" => {
            let members = v.items("outbounds");
            if members.is_empty()
                || !v.s("default").is_empty() && !members.contains(&v["default"])
                || !v["providers"].is_null()
                || v.on("use_all_providers")
            {
                return false;
            }
        }
        "vless" | "vmess" | "trojan" | "shadowsocks" | "socks" | "http" | "hysteria"
        | "hysteria2" | "tuic" | "anytls" | "naive" => {
            if v.s("server").is_empty()
                || v["type"] == "socks" && !matches!(v.opt("version", "5").as_str(), "5" | "4a")
            {
                return false;
            }
        }
        _ => return false,
    }
    true
}

fn profile_allowed(
    name: &str,
    by_tag: &HashMap<String, &Value>,
    checked: &mut HashMap<String, bool>,
    depth: usize,
) -> bool {
    if let Some(&ok) = checked.get(name) {
        return ok;
    }
    let Some(&v) = by_tag.get(name) else {
        return false;
    };
    if depth > 64 {
        return false;
    }
    if !privacy_node(v) {
        return false;
    }
    checked.insert(name.into(), false);
    for dep in v
        .items("outbounds")
        .iter()
        .chain(v.get("detour").filter(|val| !text(val).is_empty()))
    {
        if !profile_allowed(&text(dep), by_tag, checked, depth + 1) {
            return false;
        }
    }
    checked.insert(name.into(), true);
    true
}

impl Generator<'_> {
    pub(super) fn check_privacy(&self, sections: &[Value]) -> Result<()> {
        let mut checked = HashMap::new();
        let mut nodes = HashMap::new();
        for s in sections {
            if s["action"] == "block" || s["__inputs"].items("privacy").is_empty() {
                continue;
            }
            if nodes.is_empty() {
                for v in self.cfg.items("outbounds") {
                    nodes.insert(v.s("tag"), v);
                }
            }
            let name = s.s(".name");
            if !profile_allowed(&out_tag(&name), &nodes, &mut checked, 0) {
                return Err(invalid(format!("AI privacy in rule '{name}' requires proxy-only connections, groups and detours. Check for Direct, SOCKS4, unsupported or missing nodes.")));
            }
        }
        Ok(())
    }

    pub(super) fn reserve(&mut self, sections: &[Value]) {
        for s in sections {
            let name = s.s(".name");
            let action = s.s("action");
            if connection(&action)
                || matches!(
                    action.as_str(),
                    "byedpi" | "zapret" | "zapret2" | "singbox_dpi"
                )
            {
                self.tags.reserve(out_tag(&name));
            }
            if !connection(&action) {
                continue;
            }
            let inputs = &s["__inputs"];
            let check = inputs["app_check"].is_object();
            if s.on("node_probe") || s.on("pin_guard") && check {
                self.tags.reserve(format!("{}-probe", out_tag(&name)));
            }
            for u in inputs.items("urltests") {
                self.tags.reserve(groups::url_tag(&name, &u.s("id")));
            }
            for p in inputs.items("groups") {
                let key = groups::priority_tag(&name, &p.s("id"));
                if p.on("payload_check") || check {
                    self.tags.reserve(format!("{key}-probe"));
                }
                self.tags.reserve(key);
            }
        }
    }

    fn manual(&mut self, name: &str, i: usize, link: &str, pool: &mut Pool) -> Result<()> {
        let tag = self.tags.unique(&out_tag(&format!("{name}-{i}")));
        let display = extract_fragment(link);
        let parsed = links::parse(link.trim());
        let Some(Node::Valid(mut v)) = parsed else {
            let scheme = link
                .split_once("://")
                .map_or("", |(s, _)| s)
                .to_ascii_lowercase();
            let label = if display.is_empty() {
                String::new()
            } else {
                format!("'{display}' ")
            };
            let why = if matches!(parsed, Some(Node::Placeholder)) {
                "its server address is 0.0.0.0 or ::, a placeholder, not a server".into()
            } else if matches!(
                scheme.as_str(),
                "vmess"
                    | "ss"
                    | "vless"
                    | "trojan"
                    | "hysteria2"
                    | "hy2"
                    | "tuic"
                    | "anytls"
                    | "socks4"
                    | "socks4a"
                    | "socks5"
                    | "socks5h"
            ) {
                format!("the {scheme} link is invalid or uses a transport sing-box does not have")
            } else {
                "its scheme is not supported".into()
            };
            eprintln!("skipped manual proxy link {label}of rule '{name}': {why}");
            return Ok(());
        };
        let display = if display.is_empty() { &tag } else { &display };
        remove(&mut v, "share_link");
        remove(&mut v, "remark");
        set(&mut v, "tag", tag.clone());
        self.version.pin(&mut v, display);
        self.version.explicit(&v, "manual outbound", display)?;
        pool.visible.push(tag.clone());
        pool.candidates.push(tag.clone());
        pool.state["links"][&tag] = link.into();
        pool.remember(&v, display);
        self.push("outbounds", v);
        Ok(())
    }

    fn interface(&mut self, name: &str, i: usize, v: &Value, pool: &mut Pool) -> Result<()> {
        let base = format!("{name}-interface-{i}");
        let id = self.tags.unique(&out_tag(&base));
        let mut out = json!({"type":"direct","tag":id,"bind_interface":v["id"]});
        if v.on("enabled") {
            let resolver = tag(&base, "domain-resolver");
            let server = dns::server(
                &resolver,
                &v.s("dns_type"),
                &v.s("dns_server"),
                &id,
                &Value::Null,
            )?;
            array(&mut self.cfg["dns"]["servers"]).push(server);
            set(&mut out, "domain_resolver", resolver);
        }
        set(&mut out, "routing_mark", OUTBOUND_MARK);
        pool.visible.push(id.clone());
        pool.candidates.push(id);
        pool.remember(&out, &v.s("id"));
        self.push("outbounds", out);
        Ok(())
    }

    fn json_outbounds(&mut self, name: &str, items: &[Value], pool: &mut Pool) -> Result<()> {
        let mut ready = Vec::new();
        let mut tags = HashMap::new();
        let mut legacy = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let mut node = serde_json::from_str::<Value>(&text(item))
                .ok()
                .filter(Value::is_object)
                .ok_or_else(|| invalid("JSON outbound is invalid"))?;
            let display = node.s("tag").trim().to_owned();
            let old = out_tag(&format!("{name}-json-{}", i + 1));
            let base = if display.is_empty() { &old } else { &display };
            let tag = self.tags.unique(base);
            self.version.explicit(&node, "JSON outbound", base)?;
            if !display.is_empty() {
                tags.entry(display.clone()).or_insert_with(|| tag.clone());
            }
            legacy.push((old, tag.clone()));
            node["tag"] = tag.into();
            ready.push((
                node,
                if display.is_empty() {
                    format!("JSON outbound {}", i + 1)
                } else {
                    display
                },
            ));
        }
        for (a, b) in legacy {
            tags.entry(a).or_insert(b);
        }
        for (mut node, display) in ready {
            for key in ["detour", "default"] {
                if let Some(mapped) = tags.get(&node.s(key)) {
                    node[key] = mapped.clone().into();
                }
            }
            if node["outbounds"].is_array() {
                node["outbounds"] = strings(&node["outbounds"])
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .map(|s| tags.get(&s).cloned().unwrap_or(s))
                    .collect::<Vec<_>>()
                    .into();
            }
            pool.visible.push(node.s("tag"));
            if leaf(&node) {
                pool.candidates.push(node.s("tag"));
            }
            pool.remember(&node, &display);
            pool.remember_group(&node, &display);
            self.push("outbounds", node);
        }
        Ok(())
    }

    fn connection(&mut self, s: &Value, name: &str) -> Result<()> {
        let data = &s["__inputs"];
        let mut pool = Pool::new(name);
        let start = self.cfg.items("outbounds").len();
        for (i, link) in data.items("urls").iter().enumerate() {
            self.manual(name, i + 1, &text(link), &mut pool)?;
        }
        for (i, source) in data.items("sources").iter().enumerate() {
            self.source(name, i + 1, source, &mut pool)?;
        }
        let detour = s.s("outbound_detour_section");
        if s.on("outbound_detour_enabled") && !detour.is_empty() {
            for node in &mut array(&mut self.cfg["outbounds"])[start..] {
                if leaf(node) && !node.s("type").is_empty() && node.s("detour").is_empty() {
                    node["detour"] = out_tag(&detour).into();
                }
            }
        }
        for (i, item) in data.items("interfaces").iter().enumerate() {
            self.interface(name, i + 1, item, &mut pool)?;
        }
        self.json_outbounds(name, data.items("jsons"), &mut pool)?;
        if pool.visible.is_empty() {
            return Err(invalid("connection section has no usable outbounds"));
        }
        let file = format!("{name}.json");
        if groups::needs_country(data) {
            let mut previous = read_json(self.cache_dir.join(&file));
            if previous.is_null() {
                previous = read_json(self.old_cache.join(&file));
            }
            pool.state["outboundMetadata"]["countries"] = self.country.detect(
                &pool.state["servers"],
                &previous,
                &self.settings.opt("bootstrap_dns_server", "77.88.8.8"),
            );
        }
        if data
            .items("groups")
            .iter()
            .flat_map(|p| p.items("levels"))
            .any(|l| l.on("direct"))
        {
            pool.state["outboundMetadata"]["names"]["direct-out"] = "Direct".into();
        }
        let mut seen = HashSet::new();
        pool.candidates.retain(|n| seen.insert(n.clone()));
        pool.state["urltestCandidateTags"] = json!(pool.candidates);
        pool.aliases();
        self.selector(s, &mut pool)?;
        private_json(self.cache_dir.join(file), &pool.state)
            .map_err(|_| invalid(format!("failed to write section cache for {name}")))?;
        if s.on("reality_mlkem") {
            if !self.version.extended([2, 7, 2], false) {
                eprintln!("rule '{name}': post-quantum REALITY key share needs sing-box-extended 2.7.2 or newer; not applied");
            } else {
                for node in &mut array(&mut self.cfg["outbounds"])[start..] {
                    let tls = &node["tls"];
                    if tls["reality"].is_object()
                        && tls["reality"]["enabled"] != false
                        && tls["utls"].s("fingerprint").eq_ignore_ascii_case("chrome")
                    {
                        node["tls"]["reality"]["support_x25519mlkem768"] = true.into();
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn outbound(&mut self, s: &Value, sections: &[Value]) -> Result<()> {
        let action = s.s("action");
        let name = s.s(".name");
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(invalid(
                "section name is not safe for sing-box config generation",
            ));
        }
        for k in [
            "subnet",
            "subnet_text",
            "local_domain_lists",
            "local_subnet_lists",
        ] {
            if !s.list(k).is_empty() || !s.s(k).is_empty() {
                return Err(invalid(format!("section has unsupported matcher {k}")));
            }
        }
        match action.as_str() {
            a if connection(a) => self.connection(s, &name)?,
            "zapret" | "zapret2" | "byedpi" => {
                let i = sections
                    .iter()
                    .filter(|v| v.s("action") == action)
                    .position(|v| v[".name"] == name)
                    .ok_or_else(|| invalid("DPI section has no name"))?;
                let v = if action == "byedpi" {
                    json!({"type":"socks","tag":out_tag(&name),"server":providers::listen(),"server_port":providers::port(i)?,"version":"5"})
                } else {
                    json!({"type":"direct","tag":out_tag(&name),"routing_mark":providers::mark(&action,i)?})
                };
                self.push("outbounds", v);
            }
            "singbox_dpi" => {
                self.dpi.insert(name.clone(), self.version.dpi(s, &name));
                self.push("outbounds", json!({"type":"direct","tag":out_tag(&name)}));
            }
            "bypass" | "block" => (),
            "dns" => self.dns_server(s)?,
            _ => return Err(invalid(format!("unsupported action {action}"))),
        }
        Ok(())
    }
}

#[test]
fn urltest_matching_aliases_share_the_profile_metadata() {
    let mut pool = Pool::new("main");
    let alias = "🇳🇱 Amsterdam";
    pool.state["servers"] = json!({"proxy":"edge-7.example",alias:"edge-7.example"});
    pool.state["urltestGroups"] = json!({"Automatic":{"outbounds":["proxy",alias]}});
    for (field, value) in [
        ("names", alias),
        ("countries", "NL"),
        ("descriptions", "Upstream Tube"),
    ] {
        pool.state["outboundMetadata"][field][alias] = value.into();
    }
    pool.state["outboundMetadata"]["names"]["proxy"] = "proxy".into();
    pool.aliases();
    for field in ["names", "countries", "descriptions"] {
        let entries = &pool.state["outboundMetadata"][field];
        assert_eq!(entries["proxy"], entries[alias], "{field}");
    }
}
