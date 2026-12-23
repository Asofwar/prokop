//! Expand only local rule sets. Keep domain strings for sorting and
//! sampling, but never materialize unrelated CIDR arrays or the whole
//! decompiled JSON document.
use super::*;
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::result::Result as Parsed;
use std::{fmt, io::BufReader, os::unix::fs::MetadataExt};
#[derive(Default)]
struct Domains {
    hosts: Vec<String>,
    skipped: usize,
}
impl Domains {
    fn append(&mut self, mut part: Self) {
        if self.hosts.is_empty() {
            self.hosts = part.hosts;
        } else {
            self.hosts.append(&mut part.hosts);
        }
        self.skipped += part.skipped;
    }
    fn push(&mut self, mut host: String) {
        host.make_ascii_lowercase();
        if host.starts_with('.') {
            host.remove(0);
        }
        if probe::valid_host(&host) {
            self.hosts.push(host);
        } else {
            self.skipped += 1;
        }
    }
}
struct Field(bool);
impl<'de> serde::de::DeserializeSeed<'de> for Field {
    type Value = Domains;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Parsed<Domains, D::Error> {
        d.deserialize_any(self)
    }
}
impl<'de> Visitor<'de> for Field {
    type Value = Domains;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("domain or domain array")
    }
    fn visit_str<E>(self, s: &str) -> Parsed<Domains, E> {
        let mut v = Domains::default();
        if self.0 {
            v.push(s.into());
        } else {
            v.skipped = 1;
        }
        Ok(v)
    }
    fn visit_unit<E>(self) -> Parsed<Domains, E> {
        Ok(Domains::default())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Parsed<Domains, A::Error> {
        let mut v = Domains::default();
        if self.0 {
            while let Some(item) = a.next_element::<Value>()? {
                if let Value::String(s) = item {
                    v.push(s);
                } else {
                    v.skipped += 1;
                }
            }
        } else {
            while a.next_element::<IgnoredAny>()?.is_some() {
                v.skipped += 1;
            }
        }
        Ok(v)
    }
}
struct Rules;
impl<'de> Visitor<'de> for Rules {
    type Value = Domains;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("rule or rule array")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Parsed<Domains, A::Error> {
        let (mut direct, mut nested) = (Domains::default(), Domains::default());
        let mut logical = false;
        while let Some(k) = m.next_key::<String>()? {
            match k.as_str() {
                "type" => logical = m.next_value::<Value>()? == "logical",
                "rules" => nested = m.next_value()?,
                "domain" | "domain_suffix" => direct.append(m.next_value_seed(Field(true))?),
                "domain_regex" | "domain_keyword" => {
                    direct.append(m.next_value_seed(Field(false))?)
                }
                _ => {
                    m.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(if logical { nested } else { direct })
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Parsed<Domains, A::Error> {
        let mut v = Domains::default();
        while let Some(part) = a.next_element()? {
            v.append(part);
        }
        Ok(v)
    }
}
impl<'de> Deserialize<'de> for Domains {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Parsed<Self, D::Error> {
        d.deserialize_any(Rules)
    }
}
#[derive(serde::Deserialize)]
struct Source {
    #[serde(deserialize_with = "rules")]
    rules: Domains,
}
fn rules<'de, D: Deserializer<'de>>(d: D) -> Parsed<Domains, D::Error> {
    d.deserialize_seq(Rules)
}
fn domains(e: &Value) -> Parsed<Domains, &'static str> {
    if !e.is_object() {
        return Err("list_not_local");
    }
    let mut path = PathBuf::from(e.s("path"));
    if !path.is_file() {
        return Err("list_file_missing");
    }
    let temp;
    if e["format"] == "binary" {
        temp = TempDir::new(&tmp_prefix("list")).map_err(|_| "list_unreadable")?;
        let out = temp.0.join("list.json");
        if !quiet(
            &env_or("PROKOP_AUTOTUNE_SINGBOX_BIN", "/usr/bin/sing-box"),
            &[
                "rule-set",
                "decompile",
                "-o",
                &out.to_string_lossy(),
                &path.to_string_lossy(),
            ],
        ) {
            return Err("list_unreadable");
        }
        path = out;
    }
    let input = fs::File::open(path).map_err(|_| "list_unreadable")?;
    let mut data = serde_json::from_reader::<_, Source>(BufReader::new(input))
        .map_err(|_| "list_unreadable")?
        .rules;
    data.hosts.sort_unstable();
    data.hosts.dedup();
    Ok(data)
}
fn local(cfg: &Value) -> Value {
    let mut sets = json!({});
    for entry in routing::list(&cfg["route"]["rule_set"]) {
        let tag = entry.s("tag");
        if entry["type"] == "local"
            && policy::valid_tag(&tag)
            && !entry.s("path").is_empty()
            && matches!(entry.opt("format", "source").as_str(), "source" | "binary")
        {
            sets[tag] = json!({"path":entry["path"],"format":entry.opt("format","source")});
        }
    }
    sets
}
pub(super) fn visible(rows: &[Value], cfg: &Value) -> Vec<Value> {
    let sets = local(cfg);
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    for r in cfg["route"].items("rules") {
        if r.opt("action", "route") != "route" {
            continue;
        }
        let Some(s) = routing::config::section_for(rows, &r.s("outbound")) else {
            continue;
        };
        if !matches!(
            s["options"]["action"].as_str(),
            Some("zapret" | "zapret2" | "byedpi")
        ) {
            continue;
        }
        for tag in r.list("rule_set") {
            if sets[&tag].is_null() || !seen.insert(tag.clone()) {
                continue;
            }
            let label = s["options"].s("label");
            out.push(json!({"tag":tag,"rule":s["name"],"label":if label.is_empty(){s.s("name")}else{label}}));
        }
    }
    out
}
pub(super) fn show(tag: &str) -> Value {
    if !policy::valid_tag(tag) {
        return error("invalid_rule_set");
    }
    let Some(rows) = sections() else {
        return error("config_unavailable");
    };
    let cfg = singbox(&rows);
    if !visible(&rows, &cfg).iter().any(|e| e["tag"] == tag) {
        return error("invalid_rule_set");
    }
    match domains(&local(&cfg)[tag]) {
        Err(why) => json!({"status":"failed","reason":why,"rule_set":tag}),
        Ok(mut data) => {
            let n = data.hosts.len();
            data.hosts.truncate(2000);
            json!({"status":"ok","rule_set":tag,"total":n,"skipped":data.skipped,"truncated":n>2000,"domains":data.hosts})
        }
    }
}
fn sample(hosts: &[String], size: usize, dns: Option<&str>) -> Vec<String> {
    let n = hosts.len();
    let mut members = vec![];
    for i in 0..size.min(n) {
        let base = i * n / size;
        for k in 0..n.min(4) {
            let h = &hosts[(base + k) % n];
            if !members.contains(h) && dns.is_none_or(|ip| !probe::lookup(h, Some(ip)).is_empty()) {
                members.push(h.clone());
                break;
            }
        }
    }
    members
}
fn expand_one(t: &Value, entry: &Value, dns: Option<&str>) -> Value {
    let pins = t.list("pins");
    let n = t.number("sample", policy::SAMPLE as i64) as usize;
    let name = t.s("rule_set");
    let path = entry.s("path");
    let key = fs::metadata(&path).ok().map(|m| {
        format!(
            "{}|{}|{}|{}|{}|{}|{}",
            name,
            path,
            m.mtime(),
            m.len(),
            n,
            pins.join(","),
            dns.unwrap_or_default()
        )
    });
    let cache = guard::dir()
        .join("lists")
        .join(format!("{}.json", t.s("id")));
    let now = at();
    if let Some(key) = &key {
        let mut saved = bounded_json(&cache, 128 * 1024);
        if saved["key"] == *key
            && saved.number("at", 0) <= now as i64
            && saved.number("at", 0).saturating_add(saved.number("ttl", 0)) > now as i64
            && saved["view"].is_object()
        {
            return saved["view"].take();
        }
    }
    let mut view = json!({"tag":name,"total":0,"skipped":0,"pinned":!pins.is_empty(),"members":[],"missing":[],"error":null});
    let mut full = false;
    match domains(entry) {
        Err(e) => view["error"] = e.into(),
        Ok(data) => {
            let total = data.hosts.len();
            view["total"] = total.into();
            view["skipped"] = data.skipped.into();
            if pins.is_empty() {
                view["members"] = json!(sample(&data.hosts, n, dns));
            } else {
                for h in pins {
                    let k = if data.hosts.binary_search(&h).is_ok() {
                        "members"
                    } else {
                        "missing"
                    };
                    array(&mut view[k]).push(h.into());
                }
            }
            let count = view.items("members").len();
            if count == 0 {
                view["error"] = if total == 0 {
                    "list_has_no_domains"
                } else {
                    "list_domains_unresolved"
                }
                .into();
            } else {
                full = view.on("pinned") || count == n.min(total);
            }
        }
    }
    if let Some(key) = key {
        if cache
            .parent()
            .is_some_and(|dir| cache::private_dir(dir).is_ok())
        {
            let _ = private_json(
                cache,
                &json!({"key":key,"at":now,"ttl":if full{86400}else{600},"view":view}),
            );
        }
    }
    view
}
pub(super) fn expand(rows: &[Value], configured: &[Value]) -> (Vec<Value>, Value) {
    let mut targets = vec![];
    let mut lists = json!({});
    let mut sets = None;
    for t in configured {
        if t["rule_set"].is_null() {
            targets.push(t.clone());
            continue;
        }
        let id = t.s("id");
        let name = t.s("rule_set");
        let mut row = t.clone();
        row["host"] = name.clone().into();
        if !t.on("enabled") {
            row["list_error"] = "target_disabled".into();
            targets.push(row);
            continue;
        }
        let local = sets.get_or_insert_with(|| local(&singbox(rows)));
        let view = expand_one(t, &local[&name], resolver(t, rows).as_deref());
        if view.items("members").is_empty() {
            row["list_error"] = view.opt("error", "list_has_no_domains").into();
            targets.push(row);
        } else {
            for (i, h) in view.items("members").iter().enumerate() {
                targets.push(json!({"id":format!("{id}__{}",i+1),"host":h,"enabled":true,"resolver":t["resolver"],"parent":id}));
            }
        }
        lists[id] = view;
    }
    (targets, lists)
}
