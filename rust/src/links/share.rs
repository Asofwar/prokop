//! Serialize copyable links and fill a complete subscription cache in one
//! operation. An existing provider link takes precedence over a generated one.
use super::nonempty;
use crate::{as_string, json_text, Error};
use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD},
    Engine,
};
use serde_json::{json, Value};
use std::fmt::Write;

pub(crate) fn encode(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    for c in s.bytes() {
        if c.is_ascii_alphanumeric() || b"-_.~".contains(&c) {
            result.push(c as char);
        } else {
            write!(result, "%{c:02X}").unwrap();
        }
    }
    result
}

fn join(v: &Value) -> String {
    v.as_array()
        .into_iter()
        .flatten()
        .map(as_string)
        .collect::<Vec<_>>()
        .join(",")
}

fn pins(tls: &Value) -> String {
    tls["certificate_sha256"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| STANDARD.decode(s.as_str()?).ok())
        .filter(|pin| pin.len() == 32)
        .map(|pin| pin.iter().map(|b| format!("{b:02X}")).collect::<String>())
        .collect::<Vec<_>>()
        .join(",")
}

fn fields(source: &Value, names: &[(&str, &str)]) -> Value {
    let mut result = json!({});
    for &(name, key) in names {
        if !source[key].is_null() {
            result[name] = source[key].clone();
        }
    }
    result
}

fn xhttp_extra(t: &Value) -> Value {
    let mut extra = fields(
        t,
        &[
            ("xPaddingBytes", "x_padding_bytes"),
            ("noGRPCHeader", "no_grpc_header"),
            ("scMaxEachPostBytes", "sc_max_each_post_bytes"),
            ("scMinPostsIntervalMs", "sc_min_posts_interval_ms"),
            ("scStreamUpServerSecs", "sc_stream_up_server_secs"),
        ],
    );
    let xmux = fields(
        &t["xmux"],
        &[
            ("maxConcurrency", "max_concurrency"),
            ("maxConnections", "max_connections"),
            ("cMaxReuseTimes", "c_max_reuse_times"),
            ("hMaxRequestTimes", "h_max_request_times"),
            ("hMaxReusableSecs", "h_max_reusable_secs"),
            ("hKeepAlivePeriod", "h_keep_alive_period"),
        ],
    );
    if xmux.as_object().is_some_and(|o| !o.is_empty()) {
        extra["xmux"] = xmux;
    }
    extra
}

fn default<'a>(s: &'a Value, fallback: &'a str) -> std::borrow::Cow<'a, str> {
    if s.is_null() || s == "" || s == false || s == 0 {
        fallback.into()
    } else {
        as_string(s)
    }
}

fn ws_host(t: &Value) -> &Value {
    let headers = &t["headers"];
    if headers["Host"].is_null() || headers["Host"] == "" {
        &headers["host"]
    } else {
        &headers["Host"]
    }
}

fn http_host(t: &Value) -> String {
    if t["host"].as_array().is_some_and(|a| !a.is_empty()) {
        join(&t["host"])
    } else {
        as_string(&t["host"]).into_owned()
    }
}

fn enabled(v: &Value) -> bool {
    v.is_object() && v["enabled"] != false
}

#[derive(Default)]
struct Query(String);
impl Query {
    fn add(&mut self, key: &str, value: &str) {
        if value.is_empty() {
            return;
        }
        self.0.push(if self.0.is_empty() { '?' } else { '&' });
        self.0.push_str(key);
        self.0.push('=');
        self.0.push_str(&encode(value));
    }
    fn field(&mut self, key: &str, value: &Value) {
        self.add(key, &as_string(value));
    }
    fn flag(&mut self, key: &str, value: &Value) {
        if value == true {
            self.add(key, "1");
        }
    }
    fn fp(&mut self, tls: &Value) {
        if enabled(&tls["utls"]) {
            self.field("fp", &tls["utls"]["fingerprint"]);
        }
    }
    fn tls(&mut self, tls: &Value, trojan: bool) {
        if !enabled(tls) {
            if trojan {
                self.add("security", "tls");
            }
            return;
        }
        let reality = &tls["reality"];
        if enabled(reality) {
            self.add("security", "reality");
            self.field("pbk", &reality["public_key"]);
            self.field("sid", &reality["short_id"]);
        } else {
            self.add("security", "tls");
        }
        self.field("sni", &tls["server_name"]);
        self.flag("allowInsecure", &tls["insecure"]);
        self.add("pcs", &pins(tls));
        self.fp(tls);
        self.add("alpn", &join(&tls["alpn"]));
    }
    fn transport(&mut self, t: &Value) {
        let kind = default(&t["type"], "tcp");
        self.add("type", &kind);
        match kind.as_ref() {
            "ws" => {
                self.field("path", &t["path"]);
                self.field("host", ws_host(t));
            }
            "grpc" => self.field("serviceName", &t["service_name"]),
            "http" => {
                self.field("path", &t["path"]);
                self.add("host", &http_host(t));
            }
            "xhttp" => {
                for k in ["path", "host", "mode"] {
                    self.field(k, &t[k]);
                }
                let extra = xhttp_extra(t);
                if extra.as_object().is_some_and(|o| !o.is_empty()) {
                    self.add("extra", &json_text(&extra));
                }
            }
            _ => (),
        }
    }
}

fn vmess(node: &Value) -> String {
    let mut record = json!({"v":"2","ps":as_string(&node["tag"]),"add":as_string(&node["server"]),
        "port":as_string(&node["server_port"]),"id":as_string(&node["uuid"]),"aid":default(&node["alter_id"],"0"),
        "scy":default(&node["security"],"auto"),"net":"tcp","type":"none","host":"","path":"","tls":"","sni":""});
    let tls = &node["tls"];
    if enabled(tls) {
        record["tls"] = "tls".into();
        record["sni"] = as_string(&tls["server_name"]).as_ref().into();
        if tls["utls"].is_object() {
            record["fp"] = as_string(&tls["utls"]["fingerprint"]).as_ref().into();
        }
    }
    let t = &node["transport"];
    let kind = default(&t["type"], "tcp");
    record["net"] = kind.as_ref().into();
    match kind.as_ref() {
        "ws" => {
            record["path"] = as_string(&t["path"]).as_ref().into();
            record["host"] = as_string(ws_host(t)).as_ref().into();
        }
        "grpc" => record["path"] = as_string(&t["service_name"]).as_ref().into(),
        "http" => {
            record["path"] = as_string(&t["path"]).as_ref().into();
            record["host"] = http_host(t).into();
        }
        _ => (),
    }
    format!("vmess://{}", STANDARD_NO_PAD.encode(json_text(&record)))
}

fn ports(node: &Value) -> String {
    node["server_ports"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let pair = as_string(p);
            let value = match pair.split_once(':') {
                Some(("", _) | (_, "")) => return None,
                Some((lo, hi)) if lo == hi => lo.into(),
                Some((lo, hi)) => format!("{lo}-{hi}"),
                None => pair.into_owned(),
            };
            (!value.is_empty()).then_some(value)
        })
        .collect::<Vec<_>>()
        .join(",")
}

pub(crate) fn serialize(node: &Value) -> Option<String> {
    let kind = node["type"].as_str()?;
    let server = as_string(&node["server"]);
    if server.is_empty() || kind != "hysteria2" && node["server_port"].is_null() {
        return None;
    }
    let tls = &node["tls"];
    let password = as_string(&node["password"]);
    let uuid = as_string(&node["uuid"]);
    let mut scheme = kind.to_owned();
    let mut port = as_string(&node["server_port"]).into_owned();
    let mut q = Query::default();
    let auth = match kind {
        "vmess" if !uuid.is_empty() => return Some(vmess(node)),
        "vless" | "trojan" => {
            q.tls(tls, kind == "trojan");
            q.transport(&node["transport"]);
            if kind == "vless" {
                if node["encryption"] != "none" {
                    q.field("encryption", &node["encryption"]);
                }
                q.field("flow", &node["flow"]);
                q.field("packetEncoding", &node["packet_encoding"]);
                encode(nonempty(&uuid)?)
            } else {
                encode(nonempty(&password)?)
            }
        }
        "shadowsocks" => {
            scheme = "ss".into();
            let method = as_string(&node["method"]);
            URL_SAFE_NO_PAD.encode(format!("{}:{}", nonempty(&method)?, nonempty(&password)?))
        }
        "socks" | "tuic" => {
            let mut user = if kind == "socks" {
                scheme = format!("socks{}", default(&node["version"], "5"));
                encode(&as_string(&node["username"]))
            } else {
                q.field("congestion_control", &node["congestion_control"]);
                q.field("udp_relay_mode", &node["udp_relay_mode"]);
                q.flag("reduce_rtt", &node["zero_rtt_handshake"]);
                q.field("sni", &tls["server_name"]);
                q.flag("allow_insecure", &tls["insecure"]);
                q.flag("disable_sni", &tls["disable_sni"]);
                q.add("alpn", &join(&tls["alpn"]));
                q.add("pinSHA256", &pins(tls));
                encode(nonempty(&uuid)?)
            };
            if !user.is_empty() && !password.is_empty() {
                user.push(':');
                user.push_str(&encode(&password));
            }
            user
        }
        "hysteria2" | "anytls" => {
            q.field("sni", &tls["server_name"]);
            q.flag("insecure", &tls["insecure"]);
            if kind == "hysteria2" {
                let ranges = ports(node);
                if !ranges.is_empty() {
                    port = ranges;
                }
                nonempty(&port)?;
                q.add("pinSHA256", &pins(tls));
                q.add("alpn", &join(&tls["alpn"]));
                q.field("obfs", &node["obfs"]["type"]);
                q.field("obfs-password", &node["obfs"]["password"]);
            } else {
                q.add("alpn", &join(&tls["alpn"]));
                q.fp(tls);
                q.add("pinSHA256", &pins(tls));
            }
            encode(nonempty(&password)?)
        }
        _ => return None,
    };
    let host = if server.contains(':') && !server.starts_with('[') {
        format!("[{server}]")
    } else {
        server.into_owned()
    };
    let at = if auth.is_empty() { "" } else { "@" };
    let tag = as_string(&node["tag"]);
    let mut link = format!("{scheme}://{auth}{at}{host}:{port}{}", q.0);
    if !tag.is_empty() {
        link.push('#');
        link.push_str(&encode(&tag));
    }
    Some(link)
}

pub(crate) fn copyable(node: &Value) -> Option<&str> {
    let link = node["share_link"].as_str()?;
    let (scheme, _) = link.split_once("://")?;
    matches!(
        scheme.to_ascii_lowercase().as_str(),
        "vless"
            | "vmess"
            | "trojan"
            | "ss"
            | "ssr"
            | "hysteria2"
            | "hy2"
            | "tuic"
            | "anytls"
            | "socks4"
            | "socks4a"
            | "socks5"
            | "socks5h"
    )
    .then_some(link)
}

pub(crate) fn fill(node: &mut Value) -> bool {
    if copyable(node).is_some() {
        return false;
    }
    if let Some(link) = serialize(node) {
        node["share_link"] = link.into();
        return true;
    }
    false
}

pub(crate) fn populate(mut feed: Value) -> Result<Value, Error> {
    let nodes = feed
        .get_mut("outbounds")
        .and_then(Value::as_array_mut)
        .ok_or(Error::Unsupported)?;
    let mut changed = 0;
    for node in nodes.iter_mut() {
        changed += usize::from(fill(node));
    }
    let mut reply = json!({"version":1,"kind":"share","changed":changed,"count":nodes.len()});
    if changed > 0 {
        reply["feed"] = feed;
    }
    Ok(reply)
}

pub(crate) fn links(nodes: &Value) -> Result<Value, Error> {
    let values = nodes
        .as_array()
        .ok_or(Error::Usage)?
        .iter()
        .map(|node| {
            copyable(node)
                .map(str::to_owned)
                .or_else(|| serialize(node))
                .unwrap_or_default()
        })
        .collect::<Vec<_>>();
    Ok(json!({"version":1,"kind":"share","links":values}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn link_priority_and_ipv6_escaping() {
        let mut node = json!({"type":"socks","username":"a@b","password":"p+#","server":"::1","server_port":10,"tag":"#1"});
        assert!(fill(&mut node));
        assert_eq!(node["share_link"], "socks5://a%40b:p%2B%23@[::1]:10#%231");
        assert!(!fill(&mut node));
        assert_eq!(
            ports(&json!({"server_ports":["12:12","40:55","100:"]})),
            "12,40-55"
        );
    }
}
