use super::{b64, csv, decode, nonempty, num, yes, Link, STANDARD, WS};
use base64::Engine;
use serde_json::{json, Value};

pub(crate) fn fingerprint(fp: &str) -> &str {
    match fp {
        "" | "chrome" | "firefox" | "edge" | "safari" | "360" | "qq" | "ios" | "android"
        | "random" | "randomized" => fp,
        "randomizedalpn" | "randomizednoalpn" => "randomized",
        _ => "chrome",
    }
}

pub(crate) fn alpn<'a>(values: &'a str, transport: &str) -> Vec<&'a str> {
    let list = csv(values);
    match transport.to_ascii_lowercase().as_str() {
        "xhttp" if list.is_empty() => vec!["h2", "http/1.1"],
        "ws" | "httpupgrade" if !list.is_empty() => vec!["http/1.1"],
        _ => list,
    }
}

pub(crate) fn client_tls(
    sni: &str,
    names: &str,
    network: &str,
    fp: &str,
    insecure: bool,
    pins: Value,
) -> Value {
    let mut tls = json!({"enabled":true});
    if !sni.is_empty() {
        tls["server_name"] = sni.into();
    }
    if insecure {
        tls["insecure"] = true.into();
    }
    if !pins.is_null() {
        tls["certificate_sha256"] = pins;
    }
    let protocols = alpn(names, network);
    if !protocols.is_empty() {
        tls["alpn"] = protocols.into();
    }
    if !fp.is_empty() {
        tls["utls"] = json!({"enabled":true,"fingerprint":fingerprint(fp)});
    }
    tls
}

// A malformed pin rejects its node; it must not turn into unpinned TLS.
pub(crate) fn pins(value: &str) -> Option<Value> {
    let value = value.trim_matches(WS);
    if value.is_empty() {
        return Some(Value::Null);
    }
    let mut result = Vec::new();
    for item in value
        .split(',')
        .map(|s| s.trim_matches(WS))
        .filter(|s| !s.is_empty())
    {
        let hex = item.replace(':', "");
        let bytes = if hex.len() == 64 && hex.bytes().all(|c| c.is_ascii_hexdigit()) {
            (0..64)
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
                .collect::<Option<Vec<_>>>()?
        } else {
            let encoded = item.strip_suffix('=').unwrap_or(item);
            if encoded.len() != 43
                || !encoded
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'_' | b'-'))
            {
                return None;
            }
            let raw = b64(item)?;
            if raw.len() != 32 {
                return None;
            }
            raw
        };
        result.push(STANDARD.encode(bytes));
    }
    (!result.is_empty()).then(|| result.into())
}

impl Link<'_> {
    pub(super) fn pins(&self) -> Option<Value> {
        pins(self.first(&["pinSHA256", "pinsha256", "pcs"]))
    }

    // Null denotes an explicitly plain connection, None an invalid one.
    fn tls(&self) -> Option<Value> {
        let security = self.q("security");
        let sni = self.first(&["sni", "peer"]);
        let public_key = self.q("pbk");
        let reality = security == "reality" || !public_key.is_empty();
        if reality && public_key.is_empty() {
            return None;
        }
        let mut fp = self.q("fp");
        if reality && fp.is_empty() {
            fp = "chrome";
        }
        let network = self.q("type");
        let names = self.q("alpn");
        let enabled = match security {
            "tls" | "xtls" | "reality" => true,
            "" => {
                self.scheme != "vless"
                    || !sni.is_empty()
                    || !alpn(names, network).is_empty()
                    || !fp.is_empty()
            }
            _ => false,
        };
        if !enabled {
            return Some(Value::Null);
        }
        let insecure = yes(self.first(&["allowInsecure", "insecure", "allow_insecure"]));
        let mut tls = client_tls(sni, names, network, fp, insecure, self.pins()?);
        if reality {
            tls["reality"] = json!({"enabled":true,"public_key":public_key});
            if let Some(sid) = nonempty(self.q("sid")) {
                tls["reality"]["short_id"] = sid.into();
            }
        }
        Some(tls)
    }

    pub(super) fn tls_proxy(&self) -> Option<Value> {
        let mut node = self.base(&self.scheme)?;
        let auth = decode(nonempty(self.auth)?, false);
        if self.scheme == "vless" {
            node["uuid"] = auth.into();
            let encryption = self.q("encryption");
            if !matches!(encryption, "" | "none") {
                node["encryption"] = encryption.into();
            }
            match self.q("flow") {
                "" => (),
                "xtls-rprx-vision" => node["flow"] = "xtls-rprx-vision".into(),
                _ => return None,
            }
            let packet = self.q("packetEncoding");
            if matches!(packet, "xudp" | "packetaddr") {
                node["packet_encoding"] = packet.into();
            }
        } else {
            node["password"] = auth.into();
        }
        let tls = self.tls()?;
        if !tls.is_null() {
            node["tls"] = tls;
        }
        if self.scheme == "anytls" {
            return node["tls"].is_object().then_some(node);
        }
        let transport = match self.q("type").to_ascii_lowercase().as_str() {
            "xhttp" | "splithttp" => super::xhttp::transport(self),
            network => transport(
                network,
                self.q("path"),
                self.q("host"),
                self.q("ed"),
                self.q("serviceName"),
                false,
            )?,
        };
        if !transport.is_null() {
            node["transport"] = transport;
        }
        Some(node)
    }
}

pub(crate) fn transport(
    network: &str,
    path: &str,
    host: &str,
    early: &str,
    service: &str,
    vmess: bool,
) -> Option<Value> {
    let mut result = match network {
        "" | "tcp" | "raw" => return Some(Value::Null),
        "ws" | "grpc" | "httpupgrade" => json!({"type":network}),
        "http" | "h2" => json!({"type":"http"}),
        _ => return None,
    };
    if network == "grpc" {
        if !service.is_empty() {
            result["service_name"] = service.into();
        }
        return Some(result);
    }
    if network == "ws" || (network == "httpupgrade" && vmess) {
        result["path"] = nonempty(path).unwrap_or("/").into();
    } else if !path.is_empty() {
        result["path"] = path.into();
    }
    if !host.is_empty() {
        match network {
            "ws" => result["headers"] = json!({"Host":host}),
            "httpupgrade" => result["host"] = host.into(),
            _ => result["host"] = csv(host).into(),
        }
    }
    if network == "ws" {
        if let Some(size) = num(early) {
            result["max_early_data"] = size.into();
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_pins_never_weaken_the_connection() {
        let hex = vec!["00"; 32].join(":");
        let encoded = STANDARD.encode([0u8; 32]);
        assert_eq!(
            pins(&format!("{hex},{encoded}")),
            Some(json!([encoded, encoded]))
        );
        assert_eq!(pins("broken"), None);
        assert_eq!(pins(&format!("{encoded},broken")), None);
        assert_eq!(pins(" , "), None);
    }
}
