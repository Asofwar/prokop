use super::*;
use conditions::*;
use connections::{Children, Connections};

fn items(fixture: &mut Value, kind: &str) -> Vec<Value> {
    let value = if fixture[kind].is_array() || fixture[kind].is_object() {
        fixture[kind].take()
    } else {
        fixture[format!("{kind}s")].take()
    };
    match value {
        Value::Object(_) => vec![value],
        Value::Array(rows) => rows,
        _ => vec![],
    }
}

struct Inputs {
    settings: Value,
    sections: Vec<Value>,
    children: Children,
    fixture: Option<Value>,
}

impl Inputs {
    fn load(db: &mut Cursor, request: &Value) -> Result<Self> {
        let name = request.opt("name", &uci::package());
        let path = request.s("fixture");
        let mut this = if !path.is_empty() {
            let mut fixture: Value =
                serde_json::from_reader(io::BufReader::new(fs::File::open(&path)?))
                    .map_err(|_| invalid("Invalid configuration fixture"))?;
            require(fixture.is_object())?;
            Self {
                settings: fixture["settings"].take(),
                sections: items(&mut fixture, "section"),
                children: Children::new(|kind| items(&mut fixture, kind)),
                fixture: Some(fixture),
            }
        } else {
            Self {
                settings: db.section(&name, "settings"),
                sections: db.rows(&name, Some("section")),
                children: Children::new(|kind| db.rows(&name, Some(kind))),
                fixture: None,
            }
        };
        if !this.settings.is_object() {
            this.settings = json!({})
        }
        let selected = request.s("section");
        this.sections
            .retain(|s| s.is_object() && (selected.is_empty() || s[".name"] == selected));
        Ok(this)
    }
}

fn network_defaults(settings: &mut Value) -> Result<()> {
    settings["__shared_cidrs"] = embedded(include_str!("networks.json"))?;
    settings["__voice_ports"] = "5000-5020,3478,19294-19344,50000-65535".into();
    Ok(())
}

fn common_data(s: &Value, c: &Connections, matchers: bool) -> Value {
    let mut info = json!({"devices":{},"tunnel":c.tunnel(),"community":s.list("community_lists"),
        "rule_sets":s.list("rule_set"),"subnets":s.list("rule_set_with_subnets")});
    let mut source_aware = false;
    for key in [
        "source_ip_cidr",
        "excluded_source_ip_cidr",
        "fully_routed_ips",
    ] {
        let full = key == "fully_routed_ips";
        let items = if full {
            s.list(key)
        } else {
            legacy_values(s, key)
        };
        info["devices"][key] = devices(&items);
        if !full {
            source_aware |= !items.is_empty();
            info[key] = items.into();
        }
    }
    if matchers || source_aware {
        info["has_dns_matchers"] = has_dns(s).into()
    }
    info
}

fn section_data(s: &Value, c: Connections, state: bool, validation: bool) -> Value {
    let mut info = common_data(s, &c, state);
    let (domains, raw) = domains(s, validation);
    info["domains"] = domains;
    info["ports"] = nft::tokens(&s.s("ports_text"), true).into();
    info["ip_cidr"] = legacy_values(s, "ip_cidr").into();
    info["privacy"] = private_domains(s);
    info["sources"] = c.sources(state, validation);
    info["interfaces"] = c.interfaces();
    info["urltests"] = c.urltests();
    info["groups"] = c.groups();
    info["urls"] = c.urls.into();
    info["jsons"] = c.jsons.into();
    if validation {
        info["legacy"] = raw;
    }
    info
}

// Keep only the canonical representation of potentially large user lists
// in the generator. Validation and reload signatures need the raw options.
fn compact(s: &mut Value, info: &mut Value) {
    for key in [
        "domain",
        "domain_suffix",
        "domain_keyword",
        "domain_regex",
        "ip_cidr",
        "source_ip_cidr",
        "excluded_source_ip_cidr",
    ] {
        remove(s, key);
        remove(s, &format!("{key}_text"))
    }
    for key in [
        "selector_proxy_links",
        "outbound_json",
        "outbound_jsons",
        "subscription_urls",
        "interfaces",
        "interface",
        "community_lists",
        "rule_set",
        "rule_set_with_subnets",
    ] {
        remove(s, key)
    }
    if let Some(devices) = info["devices"].as_object_mut() {
        devices.retain(|_, d| {
            ["ips", "macs", "invalid_macs"]
                .iter()
                .any(|k| !d.items(k).is_empty())
        });
    }
    fn prune(v: &mut Value) {
        if let Some(map) = v.as_object_mut() {
            map.retain(|_, v| {
                !v.is_null()
                    && !v.as_array().is_some_and(Vec::is_empty)
                    && !v.as_object().is_some_and(serde_json::Map::is_empty)
            })
        }
    }
    prune(&mut info["domains"]);
    prune(info)
}

// nftables and validation must agree about the actual DNS listener.
// The first dnsmasq section can have a name or an anonymous UCI id.
fn listener(db: &mut Cursor) -> Value {
    db.rows("dhcp", Some("dnsmasq"))
        .into_iter()
        .next()
        .unwrap_or_default()
}

pub(super) fn settings(db: &mut Cursor, request: &Value, c: Value) -> Result<Value> {
    let Inputs {
        mut settings,
        mut sections,
        children,
        mut fixture,
    } = Inputs::load(db, request)?;
    let validation = request.on("validation");
    let mut privacy = false;
    let mut targets = Vec::new();
    for s in &mut sections {
        let conn = Connections::new(s, &children);
        let enabled = validation || s.flag("enabled", true);
        let mut data = if enabled {
            section_data(s, conn, validation, validation)
        } else {
            json!({"sources":conn.sources(false,false)})
        };
        if !validation {
            for source in data.items("sources") {
                let target = source.s("download_section");
                if !target.is_empty() && s[".name"] != target && !targets.contains(&target) {
                    targets.push(target)
                }
            }
        }
        if !enabled {
            continue;
        }
        privacy |= !data.items("privacy").is_empty();
        if !validation {
            compact(s, &mut data)
        }
        s["__inputs"] = data;
    }
    if !validation {
        sections.retain(|s| s.flag("enabled", true))
    }
    settings["__intercept"] = intercept(&settings, &sections).into();
    let dnsmasq = if privacy || validation {
        match &mut fixture {
            Some(f) if f["dhcp_dnsmasq"].is_object() => f["dhcp_dnsmasq"].take(),
            Some(_) => json!({}),
            None => db.section("dhcp", "@dnsmasq[0]"),
        }
    } else {
        Value::Null
    };
    let overrides = match &mut fixture {
        Some(f) if validation => items(f, "urltest_override").into(),
        _ => db.sections(&uci::package(), "urltest_override"),
    };
    let mut result = json!({});
    result["dnsmasq"] = dnsmasq;
    result["overrides"] = overrides;
    if validation {
        settings["__alice"] = alice(&settings, false);
        result["constants"] = c;
        // Validation also needs the live listener when the input is a fixture.
        result["dns_port"] = listener(db)["port"].take();
    } else {
        network_defaults(&mut settings)?;
        settings["__feeds"] = json!({"base":c["SRS_MAIN_URL"],"ads_hagezi_pro":c["SRS_ADS_HAGEZI_PRO_URL"],
            "supercell":c["SRS_SUPERCELL_URL"],"github":c["SRS_GITHUB_URL"]});
        result["targets"] = targets.into();
    }
    result["settings"] = settings;
    result["sections"] = Value::Array(sections);
    Ok(result)
}

pub(super) fn subscriptions(db: &mut Cursor, request: &Value, c: &Value) -> Result<Value> {
    let Inputs {
        settings,
        sections,
        children,
        ..
    } = Inputs::load(db, request)?;
    let mut rules = Vec::with_capacity(sections.len());
    for s in sections {
        let conn = Connections::new(&s, &children);
        rules.push(json!({".name":s[".name"],"enabled":s["enabled"],"action":s["action"],"label":s["label"],
            "__inputs":{"sources":conn.sources(true,false),"urls":conn.urls.len(),
                "interfaces":conn.devices.len(),"jsons":conn.jsons.len()}}));
    }
    let mut result = json!({"version":c["PROKOP_VERSION"]});
    result["sections"] = Value::Array(rules);
    result["settings"] = settings;
    Ok(result)
}

pub(super) fn native(db: &mut Cursor) -> Value {
    let name = uci::package();
    let children = Children::new(|kind| db.rows(&name, Some(kind)));
    Value::Array(db.rows(&name,Some("section")).iter().filter(|s|s["dns_mode"]=="native")
        .map(|s|json!({".name":s[".name"],"dns_mode":s["dns_mode"],"enabled":s["enabled"],
            "kill_switch":s["kill_switch"],"__inputs":{"tunnel":Connections::new(s,&children).tunnel()}})).collect())
}

pub(super) fn network(db: &mut Cursor, request: &Value, c: &Value) -> Result<Value> {
    let Inputs {
        mut settings,
        mut sections,
        children,
        fixture,
    } = Inputs::load(db, request)?;
    settings["__alice"] = alice(&settings, true);
    settings["__intercept"] = intercept(&settings, &sections).into();
    settings["__excluded"] = exclusions(&settings);
    network_defaults(&mut settings)?;
    let first = yes(settings.s("nfqws_first_packets").trim_ascii());
    let state = request.on("state");
    let updates = request.on("updates");
    for s in &mut sections {
        let conn = Connections::new(s, &children);
        let mut info = if state {
            section_data(s, conn, true, false)
        } else {
            let mut data = common_data(s, &conn, true);
            for k in ["source_ip_cidr", "excluded_source_ip_cidr"] {
                remove(&mut data, k)
            }
            if updates {
                data["sources"] = conn.sources(true, false)
            } else {
                data["subnets"] = s.s("rule_set_with_subnets").into()
            }
            data
        };
        info["community_nft"] = community_nft(s).into();
        if request.on("privacy") && !s.s("ai_privacy").is_empty() {
            info["privacy"] = private_domains(s)
        }
        if s["dns_mode"] == "native" {
            let signature = if s.flag("enabled", true) {
                json_text(&json!([[s[".name"], s.on("kill_switch")]]))
            } else {
                String::new()
            };
            info["native_signature"] = (signature + &json_text(&info["tunnel"])).into();
        }
        if first {
            match s["action"].as_str() {
                Some("zapret") => info["default_strategy"] = c["ZAPRET_DEFAULT_NFQWS_OPT"].clone(),
                Some("zapret2") => {
                    info["default_strategy"] = c["ZAPRET2_DEFAULT_NFQWS2_OPT"].clone()
                }
                _ => (),
            }
        }
        s["__inputs"] = info;
    }
    let mut result = json!({});
    result["settings"] = settings;
    result["sections"] = Value::Array(sections);
    if state {
        result["max_nodes"] = connections::MAX_NODES.into();
        if let Some(mut f) = fixture {
            result["dnsmasq"] = f["dhcp_dnsmasq"].take();
            result["legacy"] = f["legacy_dnsmasq_present"].take();
            result["mwan"] = f["runtime"]["mwan3_active"].clone();
        } else {
            for key in [
                "server",
                "noresolv",
                "cachesize",
                "prokop_server",
                "prokop_noresolv",
                "prokop_cachesize",
            ] {
                result["dnsmasq"][key] = db.get(&format!("dhcp.@dnsmasq[0].{key}"))?.into();
            }
            result["legacy"] = db.exists("dhcp.prokop")?.into();
            result["mwan_interfaces"] = db.sections("mwan3", "interface");
        }
    } else {
        result["dnsmasq"] = if request.on("dhcp") {
            listener(db)
        } else {
            Value::Null
        }
    }
    Ok(result)
}

#[test]
fn discord_shares_cloudflare_only_on_media_ports() {
    let mut v = json!({});
    network_defaults(&mut v).unwrap();
    let ranges = v.items("__shared_cidrs");
    for shared in ["104.16.0.0/12", "162.159.0.0/16", "2606:4700::/32"] {
        assert!(ranges.iter().any(|c| c == shared), "{shared}");
    }
    for other in ["66.22.192.0/18", "35.214.0.0/16", "1.2.3.4/32", ""] {
        assert!(!ranges.iter().any(|c| c == other), "{other}");
    }
    let ports = v.s("__voice_ports");
    for port in ["3478", "50000-65535", "5000-5020", "19294-19344"] {
        assert!(ports.split(',').any(|s| s == port));
    }
}
