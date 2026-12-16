use super::ports::{items, Ports};
use super::Error;
use serde_json::{json, Value};
use std::collections::BTreeSet;

const DOMAINS: [&str; 4] = ["domain", "domain_suffix", "domain_keyword", "domain_regex"];

pub(super) fn extract(root: &Value) -> Value {
    let mut lines = String::new();
    if let Some(rules) = root["rules"].as_array() {
        for rule in rules {
            if let Some(ips) = rule["ip_cidr"].as_array() {
                for v in ips {
                    lines.push_str(&super::as_string(v));
                    lines.push('\n');
                }
            }
        }
    }
    let mut out = json!({"version":1,"kind":"extract","bytes":lines.len()});
    out["lines"] = lines.into();
    out
}

pub(super) fn info(root: &Value) -> Value {
    fn visit(node: &Value, domains: &mut bool, addresses: &mut bool) {
        match node {
            Value::Object(obj) => {
                for (key, value) in obj {
                    if value.as_array().is_some_and(|v| !v.is_empty())
                        || value.as_str().is_some_and(|v| !v.is_empty())
                    {
                        *domains |= DOMAINS.contains(&key.as_str());
                        *addresses |= matches!(key.as_str(), "ip_cidr" | "source_ip_cidr");
                    }
                    visit(value, domains, addresses);
                }
            }
            Value::Array(values) => {
                for value in values {
                    if *domains && *addresses {
                        break;
                    }
                    visit(value, domains, addresses);
                }
            }
            _ => (),
        }
    }
    let (mut domains, mut addresses) = (false, false);
    visit(root, &mut domains, &mut addresses);
    let rules = root["rules"]
        .as_array()
        .is_some_and(|rules| !rules.is_empty());
    json!({"version":1, "kind":"info", "rules":rules, "domains":domains, "addresses":addresses})
}

fn address_key(key: &str) -> bool {
    DOMAINS.contains(&key) || matches!(key, "ip_cidr" | "ip_is_private")
}

// Only destination alternatives and ports may be decided before sing-box.
fn destination_only(rule: &Value) -> bool {
    rule.as_object().is_some_and(|obj| {
        obj.iter().all(|(key, v)| match key.as_str() {
            "type" => v == "default",
            "invert" => v == false,
            "port" | "port_range" => true,
            name => address_key(name),
        })
    })
}

#[derive(Default)]
struct Lines {
    unscoped: BTreeSet<String>,
    scoped: BTreeSet<String>,
}

impl Lines {
    fn add(&mut self, rule: &Value, ports: &Ports) -> Result<(), Error> {
        if ports.empty() {
            return Ok(());
        }
        for value in items(&rule["ip_cidr"]) {
            let source = super::as_string(value);
            let ip = source.trim_matches([' ', '\t', '\n', '\r']);
            if ip.is_empty() {
                continue;
            }
            match ports {
                Ports::Any => {
                    self.unscoped.insert(ip.to_owned());
                }
                Ports::Only(ranges) => {
                    for &(lo, hi) in ranges {
                        self.scoped.insert(if lo == hi {
                            format!("{ip} . {lo}")
                        } else {
                            format!("{ip} . {lo}-{hi}")
                        });
                    }
                }
            }
        }
        Ok(())
    }

    fn bypass(&mut self, rule: &Value, outer: &Ports) -> Result<(), Error> {
        if rule["type"] != "logical" {
            if destination_only(rule) {
                self.add(rule, &outer.intersect(&Ports::direct(rule, true)?))?;
            }
            return Ok(());
        }
        let Some(children) = rule["rules"].as_array() else {
            return Ok(());
        };
        if !rule.as_object().is_some_and(|obj| {
            obj.iter().all(|(k, v)| {
                matches!(k.as_str(), "type" | "mode" | "rules") || k == "invert" && v == false
            })
        }) {
            return Ok(());
        }
        if rule["mode"] == "or" {
            for child in children {
                self.bypass(child, outer)?;
            }
        } else if rule["mode"] == "and" {
            // An AND must have exactly one address carrier. Two address
            // conditions cannot be replaced with the union of their IPs.
            let mut carrier = None;
            let mut ports = outer.clone();
            for child in children {
                if !destination_only(child) {
                    return Ok(());
                }
                if child
                    .as_object()
                    .is_some_and(|obj| obj.iter().any(|(k, v)| address_key(k) && !v.is_null()))
                {
                    if carrier.is_some() {
                        return Ok(());
                    }
                    carrier = Some(child);
                }
                ports = ports.intersect(&Ports::direct(child, true)?);
                if ports.empty() {
                    return Ok(());
                }
            }
            if let Some(rule) = carrier {
                self.add(rule, &ports)?;
            }
        }
        Ok(())
    }

    fn capture(&mut self, rule: &Value, outer: &Ports) -> Result<(), Error> {
        let mut ports = outer.intersect(&Ports::direct(rule, false)?);
        if ports.empty() {
            return Ok(());
        }
        let children = if rule["type"] == "logical" {
            rule["rules"].as_array()
        } else {
            None
        };
        if let Some(children) = children {
            if rule["mode"] == "and" {
                for child in children {
                    ports = ports.intersect(&Ports::required(child)?);
                    if ports.empty() {
                        return Ok(());
                    }
                }
            }
            for child in children {
                self.capture(child, &ports)?;
            }
        }
        self.add(rule, &ports)
    }
}

fn text(lines: BTreeSet<String>) -> String {
    let mut out = String::new();
    for line in lines {
        out.push_str(&line);
        out.push('\n');
    }
    out
}

pub(super) fn nft(root: &Value, mode: &str, ports: &Value, ranges: &Value) -> Result<Value, Error> {
    if !ports.is_array() || !ranges.is_array() {
        return Err(Error::Unsupported);
    }
    let outer = Ports::parse(ports, ranges, false)?;
    let mut lines = Lines::default();
    for rule in root["rules"].as_array().ok_or(Error::Unsupported)? {
        match mode {
            "bypass" => lines.bypass(rule, &outer)?,
            "capture" => lines.capture(rule, &outer)?,
            _ => return Err(Error::Usage),
        }
    }
    let unscoped = text(lines.unscoped);
    let scoped = text(lines.scoped);
    let mut reply = json!({"version":1,"kind":"nft","mode":mode,
        "unscoped_bytes":unscoped.len(),"scoped_bytes":scoped.len()});
    reply["unscoped"] = unscoped.into();
    reply["scoped"] = scoped.into();
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_capture_can_include_source_limited_ips() {
        let root = json!({"rules":[{"type":"logical","mode":"or","rules":[
            {"ip_cidr":"10.0.0.0/8","source_ip_cidr":"192.0.2.4"},{"ip_cidr":"::1","port":53}
        ]}]});
        for mode in ["capture", "bypass"] {
            let result = nft(&root, mode, &json!([]), &json!([])).unwrap();
            assert_eq!(result["scoped"], "::1 . 53\n");
            assert_eq!(
                result["unscoped"],
                if mode == "bypass" { "" } else { "10.0.0.0/8\n" }
            );
        }
    }
}
