//! Convert each Xray outbound once, then resolve tags, detours and balancers
//! within its source configuration. Only the final tag namespace is shared.
use crate::as_string;
use crate::links::{csv, nonempty, port, tls, xhttp, yes};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

fn array(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn first<'a>(values: &[&'a Value]) -> &'a str {
    values
        .iter()
        .filter_map(|v| v.as_str())
        .find(|s| !s.is_empty())
        .unwrap_or("")
}

fn truth(v: &Value) -> bool {
    yes(&as_string(v))
}

fn client(settings: &Value, network: &str) -> Option<Value> {
    let sni = first(&[
        &settings["serverName"],
        &settings["server_name"],
        &settings["sni"],
    ]);
    let pins = tls::pins(&as_string(&settings["pinnedPeerCertSha256"]))?;
    let insecure = truth(&settings["allowInsecure"]) || truth(&settings["insecure"]);
    let mut tls = tls::client_tls(sni, "", "", "", insecure, pins);
    let alpn = &settings["alpn"];
    let protocols = if alpn.is_array() {
        alpn.clone()
    } else {
        Value::from(csv(&as_string(alpn)))
    };
    if array(&protocols).is_empty() {
        if network == "xhttp" {
            tls["alpn"] = json!(["h2", "http/1.1"]);
        }
    } else if matches!(network, "ws" | "httpupgrade") {
        tls["alpn"] = json!(["http/1.1"]);
    } else {
        tls["alpn"] = protocols;
    }
    Some(tls)
}

fn xray_tls(stream: &Value, network: &str) -> Option<Value> {
    let security = as_string(&stream["security"]).to_ascii_lowercase();
    let reality = &stream["realitySettings"];
    let settings = if security == "reality" {
        reality
    } else {
        &stream["tlsSettings"]
    };
    let configured = |value: &Value| value.as_object().is_some_and(|m| !m.is_empty());
    if !matches!(security.as_str(), "tls" | "xtls" | "reality") && !configured(settings) {
        return Some(Value::Null);
    }
    let mut tls = client(settings, network)?;
    let fp = tls::fingerprint(first(&[&settings["fingerprint"], &settings["fp"]]));
    if !fp.is_empty() {
        tls["utls"] = json!({"enabled":true,"fingerprint":fp});
    }
    if security == "reality" || configured(reality) {
        tls["reality"] = json!({"enabled":true});
        for (key, camel) in [("public_key", "publicKey"), ("short_id", "shortId")] {
            let s = first(&[
                &reality[camel],
                &reality[key],
                &settings[camel],
                &settings[key],
            ]);
            if !s.is_empty() {
                tls["reality"][key] = s.into();
            }
        }
        if fp.is_empty() {
            tls["utls"] = json!({"enabled":true,"fingerprint":"chrome"});
        }
    }
    Some(tls)
}

fn transport(stream: &Value, network: &str) -> Option<Value> {
    let ws = &stream["wsSettings"];
    let grpc = &stream["grpcSettings"];
    let http = &stream["httpSettings"];
    let upgrade = &stream["httpupgradeSettings"];
    match network {
        "xhttp" | "splithttp" => {
            let settings = if network == "splithttp" && stream["xhttpSettings"].is_null() {
                &stream["splithttpSettings"]
            } else {
                &stream["xhttpSettings"]
            };
            Some(xhttp::from_settings(settings))
        }
        "http" | "h2" => {
            let mut t = json!({"type":"http"});
            let path = &http["path"];
            if let Some(value) = array(path).first() {
                t["path"] = as_string(value).as_ref().into();
            } else if !as_string(path).is_empty() {
                t["path"] = as_string(path).as_ref().into();
            }
            let hosts = &http["host"];
            if hosts.is_array() {
                t["host"] = hosts.clone();
            } else if !as_string(hosts).is_empty() {
                t["host"] = csv(&as_string(hosts)).into();
            }
            Some(t)
        }
        _ => tls::transport(
            network,
            first(&[if network == "ws" {
                &ws["path"]
            } else {
                &upgrade["path"]
            }]),
            if network == "ws" {
                first(&[&ws["headers"]["Host"], &ws["headers"]["host"]])
            } else {
                first(&[&upgrade["host"]])
            },
            "",
            first(&[&grpc["serviceName"], &grpc["service_name"]]),
            false,
        ),
    }
}

fn convert(outbound: &Value) -> Option<Value> {
    let settings = &outbound["settings"];
    let stream = &outbound["streamSettings"];
    let proto = as_string(&outbound["protocol"]).to_ascii_lowercase();
    let (kind, details) = match proto.as_str() {
        "vless" => ("vless", &settings["vnext"][0]),
        "socks" => ("socks", &settings["servers"][0]),
        "hysteria" => ("hysteria2", settings),
        _ => return None,
    };
    let server = if kind == "hysteria2" {
        first(&[&details["address"], &details["server"]])
    } else {
        first(&[&details["address"]])
    };
    let port = port(&as_string(&details["port"]))?;
    let mut node = json!({"type":kind,"tag":"","server":nonempty(server)?,"server_port":port});
    let user = &details["users"][0];
    match kind {
        "vless" => {
            node["uuid"] = nonempty(first(&[&user["id"]]))?.into();
            match first(&[&user["flow"]]) {
                "" => (),
                "xtls-rprx-vision" => node["flow"] = "xtls-rprx-vision".into(),
                _ => return None,
            }
            if let Some(s) = nonempty(first(&[&user["encryption"]])).filter(|&s| s != "none") {
                node["encryption"] = s.into();
            }
            let network = as_string(&stream["network"]).to_ascii_lowercase();
            let t = transport(stream, &network)?;
            let tls = xray_tls(stream, &network)?;
            if !tls.is_null() {
                node["tls"] = tls;
            }
            if !t.is_null() {
                node["transport"] = t;
            }
        }
        "socks" => {
            node["version"] = "5".into();
            if let Some(s) = nonempty(first(&[&user["user"]])) {
                node["username"] = s.into();
            }
            if let Some(s) = nonempty(first(&[&user["pass"], &user["password"]])) {
                node["password"] = s.into();
            }
        }
        _ => {
            let hy = &stream["hysteriaSettings"];
            let version = if settings["version"].is_null() {
                &hy["version"]
            } else {
                &settings["version"]
            };
            if as_string(version) != "2" {
                return None;
            }
            node["password"] = nonempty(first(&[
                &hy["auth"],
                &settings["auth"],
                &settings["password"],
            ]))?
            .into();
            node["tls"] = client(&stream["tlsSettings"], "")?;
        }
    }
    Some(node)
}

// Repeated provider tags are common across Xray configs. Remember the
// first possible suffix instead of walking all prior names for every row.
#[derive(Default)]
struct Tags {
    used: HashSet<String>,
    next: HashMap<String, u32>,
}

impl Tags {
    fn unique(&mut self, base: &str) -> String {
        let base = nonempty(base).unwrap_or("server");
        if self.used.insert(base.into()) {
            return base.into();
        }
        let suffix = self.next.entry(base.into()).or_insert(1);
        while *suffix < 100000 {
            let candidate = format!("{base}-{suffix}");
            *suffix += 1;
            if self.used.insert(candidate.clone()) {
                return candidate;
            }
        }
        let last = format!("{base}-overflow");
        self.used.insert(last.clone());
        last
    }

    fn release(&mut self, tag: &str) {
        self.used.remove(tag);
        // A display name can replace a numbered tag. Make that number
        // available again, even if the provider supplied it explicitly.
        if let Some((base, tail)) = tag.rsplit_once('-') {
            if let (Some(next), Ok(n)) = (self.next.get_mut(base), tail.parse::<u32>()) {
                if n > 0 && n < *next && n.to_string() == tail {
                    *next = n;
                }
            }
        }
    }
}

fn options(group: &mut Value, config: &Value) {
    let obs = &config["observatory"];
    let burst = if config["burstObservatory"].is_null() {
        &config["burst_observatory"]
    } else {
        &config["burstObservatory"]
    };
    let ping = if burst["pingConfig"].is_null() {
        &burst["ping_config"]
    } else {
        &burst["pingConfig"]
    };
    let url = first(&[
        &ping["destination"],
        &ping["url"],
        &obs["probeURL"],
        &obs["probeUrl"],
        &obs["probe_url"],
    ]);
    let interval = first(&[
        &ping["interval"],
        &obs["probeInterval"],
        &obs["probe_interval"],
    ]);
    if !url.is_empty() {
        group["url"] = url.into();
    }
    if !interval.is_empty() {
        group["interval"] = interval.into();
    }
    // Xray's leastLoad failure ratio is not a latency threshold in ms.
    group["idle_timeout"] = "30m".into();
    group["tolerance"] = 175.into();
    group["interrupt_exist_connections"] = true.into();
}

struct Planned<'a> {
    source: String,
    detour: &'a str,
    node: Value,
}

fn config_nodes(config: &Value, taken: &mut Tags, out: &mut Vec<Value>) {
    let mut planned = Vec::new();
    let mut tags = HashMap::new();
    let mut order = Vec::new();
    for (index, original) in array(&config["outbounds"]).iter().enumerate() {
        let Some(mut node) = convert(original) else {
            continue;
        };
        let source = nonempty(first(&[&original["tag"]]))
            .map(str::to_owned)
            .unwrap_or_else(|| {
                format!(
                    "{}-{}",
                    as_string(&original["protocol"]).to_ascii_lowercase(),
                    index + 1
                )
            });
        let tag = taken.unique(&source);
        node["tag"] = tag.clone().into();
        if tags.insert(source.clone(), tag).is_none() {
            order.push(source.clone());
        }
        let detour = first(&[
            &original["streamSettings"]["sockopt"]["dialerProxy"],
            &original["sockopt"]["dialerProxy"],
        ]);
        planned.push(Planned {
            source,
            detour,
            node,
        });
    }
    if planned.is_empty() {
        return;
    }
    let display = first(&[
        &config["remarks"],
        &config["remark"],
        &config["name"],
        &config["ps"],
    ]);
    let description = first(&[
        &config["meta"]["serverDescription"],
        &config["meta"]["server_description"],
        &config["server-description"],
    ]);
    let mut groups = Vec::new();
    let mut include = HashSet::new();
    for b in array(&config["routing"]["balancers"]) {
        let mut members = Vec::new();
        let selectors = array(&b["selector"]);
        for name in &order {
            if selectors.iter().any(|v| {
                v.as_str()
                    .and_then(nonempty)
                    .is_some_and(|s| name.starts_with(s))
            }) {
                include.insert(name.clone());
                members.push(tags[name].clone());
            }
        }
        if !members.is_empty() {
            groups.push((first(&[&b["tag"]]), members));
        }
    }
    let mut primary = None;
    if groups.is_empty() {
        let selected = array(&config["routing"]["rules"])
            .iter()
            .filter_map(|r| r["outboundTag"].as_str())
            .find(|&name| tags.contains_key(name))
            .or_else(|| tags.contains_key("proxy").then_some("proxy"))
            .or_else(|| {
                planned
                    .iter()
                    .find(|p| p.detour.is_empty())
                    .map(|p| p.source.as_str())
            })
            .unwrap_or(&order[0])
            .to_owned();
        if !display.is_empty() {
            if let Some(item) = planned.iter_mut().find(|p| p.source == selected) {
                let new = taken.unique(display);
                taken.release(item.node["tag"].as_str().unwrap_or(""));
                item.node["tag"] = new.clone().into();
                tags.insert(selected.clone(), new);
            }
        }
        primary = Some(selected);
    } else {
        let count = groups.len();
        for (idx, (tag, members)) in groups.into_iter().enumerate() {
            let base = if count == 1 && !display.is_empty() {
                display.to_owned()
            } else if !tag.is_empty() {
                tag.to_owned()
            } else if !display.is_empty() {
                format!("{display}-{}", idx + 1)
            } else {
                "urltest".to_owned()
            };
            let mut group = json!({"type":"urltest","tag":taken.unique(&base),"outbounds":members,"remark":base,"__prokop_allow_group":true});
            if !description.is_empty() {
                group["__prokop_description"] = description.into();
            }
            options(&mut group, config);
            out.push(group);
        }
    }
    for p in &planned {
        if tags.contains_key(p.detour) {
            include.insert(p.detour.to_owned());
        }
    }
    for Planned {
        source,
        detour,
        mut node,
    } in planned
    {
        if primary.as_ref() == Some(&source) {
            node["remark"] = nonempty(display).unwrap_or(&source).into();
            if !description.is_empty() {
                node["__prokop_description"] = description.into();
            }
        } else if include.contains(&source) {
            node["__prokop_hidden"] = true.into();
        } else {
            continue;
        }
        if let Some(tag) = tags.get(detour) {
            node["detour"] = tag.as_str().into();
        }
        out.push(node);
    }
}

pub(super) fn convert_configs(value: &Value) -> Vec<Value> {
    let config = |v: &Value| {
        array(&v["outbounds"])
            .iter()
            .any(|n| n["protocol"].is_string())
    };
    let mut out = Vec::new();
    let configs = if value.is_array() {
        array(value)
    } else {
        std::slice::from_ref(value)
    };
    if configs.first().is_some_and(config) {
        let mut taken = Tags::default();
        for c in configs.iter().filter(|v| config(v)) {
            config_nodes(c, &mut taken, &mut out);
        }
    }
    out
}

#[test]
fn reused_tag_uses_lowest_free_suffix() {
    let mut tags = Tags::default();
    assert_eq!(tags.unique("node-2"), "node-2");
    assert_eq!(tags.unique("node"), "node");
    assert_eq!(tags.unique("node"), "node-1");
    assert_eq!(tags.unique("node"), "node-3");
    tags.release("node-2");
    assert_eq!(tags.unique("node"), "node-2");
    tags.release("node");
    assert_eq!(tags.unique("node"), "node");
    assert_eq!(tags.unique("node"), "node-4");
}
