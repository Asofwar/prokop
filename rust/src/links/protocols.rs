use super::{
    authority, b64, csv, decode, nonempty, num, placeholder, port, query, split, text, tls, yes,
    Link, Node, WS,
};
use serde_json::{json, Value};

pub(crate) struct Tuic<'a> {
    pub congestion: &'a str,
    pub relay: &'a str,
    pub zero_rtt: &'a str,
    pub sni: &'a str,
    pub insecure: &'a str,
    pub disable_sni: &'a str,
    pub alpn: &'a str,
    pub pins: Value,
}

impl Tuic<'_> {
    pub(crate) fn apply(self, node: &mut Value) {
        let flow = self.congestion.to_ascii_lowercase();
        if matches!(flow.as_str(), "cubic" | "new_reno" | "bbr") {
            node["congestion_control"] = flow.into();
        }
        let relay = self.relay.to_ascii_lowercase();
        if matches!(relay.as_str(), "native" | "quic") {
            node["udp_relay_mode"] = relay.into();
        }
        if yes(self.zero_rtt) {
            node["zero_rtt_handshake"] = true.into();
        }
        let mut tls = json!({"enabled":true});
        if let Some(sni) = nonempty(self.sni) {
            tls["server_name"] = sni.into();
        }
        for (field, value) in [
            ("insecure", self.insecure),
            ("disable_sni", self.disable_sni),
        ] {
            if yes(value) {
                tls[field] = true.into();
            }
        }
        let alpn = csv(self.alpn);
        if !alpn.is_empty() {
            tls["alpn"] = alpn.into();
        }
        if !self.pins.is_null() {
            tls["certificate_sha256"] = self.pins;
        }
        node["tls"] = tls;
    }
}

impl Link<'_> {
    pub(super) fn socks(&self) -> Option<Value> {
        let (username, password) = split(self.auth, ':');
        let username = decode(username, false);
        let password = decode(password, false);
        let mut node = self.base("socks")?;
        let version = &self.scheme[5..];
        if !version.is_empty() {
            node["version"] = if version == "5h" { "5" } else { version }.into();
        }
        if !username.is_empty() {
            node["username"] = username.as_str().into();
        }
        if !password.is_empty() && password != username {
            node["password"] = password.into();
        }
        Some(node)
    }

    pub(super) fn tuic(&self) -> Option<Value> {
        let (uuid, password) = split(self.auth, ':');
        let uuid = decode(nonempty(uuid)?, false);
        let port = port(self.port)?;
        let mut node = json!({"type":"tuic","tag":self.tag(port),"server":self.host,
            "server_port":port,"uuid":uuid,"share_link":self.raw});
        if !password.is_empty() {
            node["password"] = decode(password, false).into();
        }
        Tuic {
            congestion: self.first(&["congestion_control", "congestion-control"]),
            relay: self.first(&["udp_relay_mode", "udp-relay-mode"]),
            zero_rtt: self.first(&["reduce_rtt", "zero_rtt_handshake"]),
            sni: self.first(&["sni", "peer"]),
            insecure: self.first(&["allow_insecure", "allowInsecure", "insecure"]),
            disable_sni: self.q("disable_sni"),
            alpn: self.q("alpn"),
            pins: self.pins()?,
        }
        .apply(&mut node);
        Some(node)
    }

    pub(super) fn hysteria(&self) -> Option<Value> {
        let single = num(self.port).map(|n| n.to_string());
        let value = nonempty(self.q("mport").trim_matches(WS))
            .unwrap_or_else(|| single.as_deref().unwrap_or(self.port));
        let mut tls = json!({"enabled":true});
        if let Some(sni) = nonempty(self.q("sni")) {
            tls["server_name"] = sni.into();
        }
        if yes(self.first(&["allowInsecure", "insecure"])) {
            tls["insecure"] = true.into();
        }
        let pins = self.pins()?;
        if !pins.is_null() {
            tls["certificate_sha256"] = pins;
        }
        if let Some(names) = nonempty(self.q("alpn")) {
            tls["alpn"] = csv(names).into();
        }
        let mut node = json!({"type":"hysteria2","tag":self.tag(value),"share_link":self.raw,
            "server":self.host,"password":decode(nonempty(self.auth)?,false),"tls":tls});
        if value.contains([',', '-']) {
            let mut ports = Vec::new();
            for part in value.split(',') {
                let (lo, hi) = part.split_once('-').unwrap_or((part, part));
                let lo = port(lo.trim_matches(WS))?;
                let hi = port(hi.trim_matches(WS))?;
                if lo > hi {
                    return None;
                }
                ports.push(format!("{lo}:{hi}"));
            }
            node["server_ports"] = ports.into();
        } else {
            node["server_port"] = port(value.trim_matches(WS))?.into();
        }
        if let Some(network) = nonempty(self.q("network")) {
            node["network"] = network.into();
        }
        for (key, field) in [("upmbps", "up_mbps"), ("downmbps", "down_mbps")] {
            if let Some(n) = num(self.q(key)) {
                node[field] = n.into();
            }
        }
        let obfs = self.q("obfs");
        if !matches!(obfs, "" | "none") {
            node["obfs"] = json!({"type":obfs});
            if let Some(password) = nonempty(self.q("obfs-password")) {
                node["obfs"]["password"] = password.into();
            }
        }
        Some(node)
    }
}

pub(super) fn shadowsocks(raw: &str, body: &str) -> Option<Node> {
    let (body, fragment) = split(body, '#');
    let (body, params) = split(body, '?');
    let decoded;
    let body = if body.contains('@') {
        body
    } else {
        decoded = String::from_utf8(b64(body)?).ok()?;
        &decoded
    };
    let (auth, hostport) = body.rsplit_once('@')?;
    let mut auth = decode(auth, false);
    if !auth.split_once(':').is_some_and(|(method, pass)| {
        !method.is_empty() && !pass.is_empty() && pass.matches(':').count() <= 1
    }) {
        auth = String::from_utf8(b64(&auth)?).ok()?;
    }
    let (method, password) = auth.split_once(':')?;
    if method.is_empty() {
        return None;
    }
    let (host, number) = authority(hostport)?;
    if placeholder(host) {
        return Some(Node::Placeholder);
    }
    let number = port(number)?;
    if method == "ss" || password.is_empty() {
        return None;
    }
    let tag = if fragment.is_empty() {
        format!("{host}:{number}")
    } else {
        decode(fragment, true)
    };
    let mut node = json!({"type":"shadowsocks","tag":tag,"share_link":raw,
        "server":host,"server_port":number,"method":method,"password":password});
    let q = query(params);
    let mut plugin = q["plugin"].as_str().unwrap_or("");
    let mut opts = q["plugin-opts"].as_str().unwrap_or("");
    if opts.is_empty() {
        if let Some((name, rest)) = plugin.split_once(';').filter(|(name, _)| !name.is_empty()) {
            plugin = name;
            opts = rest;
        }
    }
    if !plugin.is_empty() {
        node["plugin"] = plugin.into();
    }
    if !opts.is_empty() {
        node["plugin_opts"] = opts.into();
    }
    Some(Node::Valid(node))
}

fn integer(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_f64() {
        return Some(n as i64);
    }
    let s = value.as_str()?.trim_start();
    let offset = usize::from(s.starts_with(['+', '-']));
    let digits = s[offset..].bytes().take_while(u8::is_ascii_digit).count();
    s[..offset + digits].parse().ok()
}

pub(super) fn vmess(raw: &str, body: &str) -> Option<Node> {
    let decoded = String::from_utf8(b64(split(body, '#').0)?).ok()?;
    let data: Value = serde_json::from_str(&decoded.replace(['\r', '\n'], "")).ok()?;
    if !data.is_object() {
        return None;
    }
    let s = |key: &str| text(&data[key]);
    let server = s("add");
    if placeholder(&server) {
        return Some(Node::Placeholder);
    }
    let uuid = s("id");
    let port = u16::try_from(integer(&data["port"])?).ok()?;
    if server.is_empty() || uuid.is_empty() || port == 0 {
        return None;
    }
    let tag = nonempty(&s("ps"))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{server}:{port}"));
    let mut node = json!({"type":"vmess","tag":tag,"share_link":raw,"server":server,
        "server_port":port,"uuid":uuid,"security":nonempty(&s("scy")).unwrap_or("auto")});
    if !s("aid").is_empty() {
        node["alter_id"] = integer(&data["aid"])
            .map(Value::from)
            .unwrap_or_else(|| "NaN".into());
    }
    let network = s("net");
    if data["tls"] == true || matches!(s("tls").as_str(), "tls" | "true") {
        node["tls"] = tls::client_tls(
            &s("sni"),
            &s("alpn"),
            &network,
            &s("fp"),
            false,
            Value::Null,
        );
    }
    let transport = tls::transport(&network, &s("path"), &s("host"), "", &s("path"), true)?;
    if !transport.is_null() {
        node["transport"] = transport;
    }
    Some(Node::Valid(node))
}
