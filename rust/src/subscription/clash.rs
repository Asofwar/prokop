use super::yaml::{self, Record};
use crate::links::{nonempty, num, placeholder, protocols::Tuic, tls, yes, Node, WS};
use serde_json::{json, Value};

fn transport(r: &Record, network: &str) -> Option<Value> {
    let field = |k: &str| r.get(k).map_or("", String::as_str);
    Some(match network {
        "" | "tcp" => Value::Null,
        "ws" => {
            let path = nonempty(field("ws-opts.path")).unwrap_or("/");
            let mut result = json!({"type":"ws","path":path});
            if let Some(host) = nonempty(field("ws-opts.headers.Host")) {
                result["headers"] = json!({"Host":host});
            }
            result
        }
        "grpc" => {
            let mut result = json!({"type":"grpc"});
            if let Some(service) = nonempty(field("grpc-opts.grpc-service-name")) {
                result["service_name"] = service.into();
            }
            result
        }
        "h2" => {
            let mut result = json!({"type":"http"});
            if let Some(path) = nonempty(field("h2-opts.path")) {
                result["path"] = path.into();
            }
            let hosts = yaml::list(field("h2-opts.host"));
            if !hosts.is_empty() {
                result["host"] = hosts.into();
            }
            result
        }
        _ => return None,
    })
}

// Integer parsing consumes a signed decimal prefix. Protocol-specific integers
// that require an all-digit string use num() instead.
fn decimal(s: &str) -> Option<i64> {
    let s = s.trim_start_matches(WS);
    let tail = s.strip_prefix(['+', '-']).unwrap_or(s);
    let end = s.len() - tail.len() + tail.bytes().take_while(u8::is_ascii_digit).count();
    s[..end].parse().ok()
}

fn parse(r: &Record) -> Option<Node> {
    let field = |k: &str| r.get(k).map_or("", String::as_str);
    let first = |a: &str, b: &str| nonempty(field(a)).unwrap_or_else(|| field(b));
    let server = nonempty(field("server"))?;
    if placeholder(server) {
        return Some(Node::Placeholder);
    }
    let port = u16::try_from(decimal(field("port"))?)
        .ok()
        .filter(|&p| p > 0)?;
    let mut kind = field("type").to_ascii_lowercase();
    kind = match kind.as_str() {
        "ss" => "shadowsocks".into(),
        "socks5" => "socks".into(),
        "hy2" => "hysteria2".into(),
        _ => kind,
    };
    let name = nonempty(field("name"))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{server}:{}", field("port")));
    let mut node = json!({"type":kind,"tag":name,"server":server,"server_port":port});
    let network = field("network").to_ascii_lowercase();
    let raw = field("alpn");
    let raw = raw.strip_prefix('[').unwrap_or(raw);
    let alpn: String = raw
        .strip_suffix(']')
        .unwrap_or(raw)
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let sni = first("sni", "servername");
    let skip = field("skip-cert-verify");
    let fp = field("fingerprint");
    let hex = fp.trim_matches(WS).replace(':', "");
    let pinned = hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit());
    let pins = if pinned { tls::pins(fp)? } else { Value::Null };
    let password = field("password");
    match kind.as_str() {
        "shadowsocks" => {
            node["method"] = nonempty(field("cipher")).filter(|&s| s != "ss")?.into();
            node["password"] = nonempty(password)?.into();
        }
        "vmess" => {
            node["uuid"] = nonempty(field("uuid"))?.into();
            node["security"] = nonempty(field("cipher")).unwrap_or("auto").into();
            if let Some(id) = nonempty(first("alterId", "alter-id")) {
                node["alter_id"] = decimal(id).map_or_else(|| json!("NaN"), Value::from);
            }
        }
        "vless" => {
            node["uuid"] = nonempty(field("uuid"))?.into();
            if let Some(e) = nonempty(field("encryption")).filter(|&s| s != "none") {
                node["encryption"] = e.into();
            }
            match field("flow") {
                "" => (),
                "xtls-rprx-vision" => node["flow"] = "xtls-rprx-vision".into(),
                _ => return None,
            }
            let packet = first("packet-encoding", "packetEncoding");
            if matches!(packet, "xudp" | "packetaddr") {
                node["packet_encoding"] = packet.into();
            }
        }
        "trojan" | "anytls" => node["password"] = nonempty(password)?.into(),
        "hysteria2" => {
            node["password"] = nonempty(password)?.into();
            node["tls"] = tls::client_tls(sni, &alpn, "", "", yes(skip), pins);
            if let Some(obfs) = nonempty(field("obfs")).filter(|&s| s != "none") {
                node["obfs"] = json!({"type":obfs});
                if let Some(p) = nonempty(first("obfs-password", "obfs-opts.password")) {
                    node["obfs"]["password"] = p.into();
                }
            }
            return Some(Node::Valid(node));
        }
        "tuic" => {
            node["uuid"] = nonempty(field("uuid"))?.into();
            if !password.is_empty() {
                node["password"] = password.into();
            }
            Tuic {
                congestion: first("congestion-controller", "congestion-control"),
                relay: field("udp-relay-mode"),
                zero_rtt: field("reduce-rtt"),
                sni,
                insecure: skip,
                disable_sni: field("disable-sni"),
                alpn: &alpn,
                pins,
            }
            .apply(&mut node);
            return Some(Node::Valid(node));
        }
        "socks" => {
            node["version"] = "5".into();
            for key in ["username", "password"] {
                if let Some(s) = nonempty(field(key)) {
                    node[key] = s.into();
                }
            }
        }
        _ => return None,
    }
    if matches!(kind.as_str(), "trojan" | "anytls" | "vmess" | "vless") {
        let network = if kind == "anytls" {
            ""
        } else {
            network.as_str()
        };
        let key = field("reality-opts.public-key");
        let mut fp = nonempty(field("client-fingerprint")).unwrap_or(if pinned { "" } else { fp });
        if !key.is_empty() && fp.is_empty() {
            fp = "chrome";
        }
        if matches!(kind.as_str(), "trojan" | "anytls")
            || yes(field("tls"))
            || !sni.is_empty()
            || !tls::alpn(&alpn, network).is_empty()
            || !fp.is_empty()
        {
            let mut tls = tls::client_tls(sni, &alpn, network, fp, yes(skip), pins);
            if !key.is_empty() {
                tls["reality"] = json!({"enabled":true,"public_key":key});
                if let Some(sid) = nonempty(field("reality-opts.short-id")) {
                    tls["reality"]["short_id"] = sid.into();
                }
            }
            node["tls"] = tls;
        }
        let t = transport(r, network)?;
        if !t.is_null() {
            node["transport"] = t;
        }
        if kind == "anytls" {
            for (key, dest) in [
                ("idle-session-check-interval", "idle_session_check_interval"),
                ("idle-session-timeout", "idle_session_timeout"),
            ] {
                let s = field(key);
                if num(s).is_some() {
                    node[dest] = format!("{s}s").into();
                }
            }
            if let Some(n) = num(field("min-idle-session")) {
                node["min_idle_session"] = n.into();
            }
        }
    }
    Some(Node::Valid(node))
}

pub(super) fn nodes(data: &str) -> impl Iterator<Item = Option<Node>> {
    yaml::records(data).into_iter().map(|r| parse(&r))
}
