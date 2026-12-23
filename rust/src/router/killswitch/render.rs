//! Render dnsmasq's deny list from the effective sing-box route order.
//! A rule set may contain hundreds of thousands of names. Decode it only
//! once and borrow its names for every protected/standby/device pass.
use super::*;
use std::rc::Rc;

fn many(v: &Value) -> &[Value] {
    match v {
        Value::Null => &[],
        Value::Array(v) => v,
        _ => std::slice::from_ref(v),
    }
}
fn names(v: &Value) -> impl Iterator<Item = String> + '_ {
    many(v).iter().map(text)
}
fn ancestors(domain: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(domain), |s| {
        s.split_once('.').map(|(_, parent)| parent)
    })
}
fn normalized(s: &str) -> Option<String> {
    let name = s.trim().trim_matches('.');
    if name.is_empty()
        || name.len() > 253
        || name.split('.').any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        })
    {
        return None;
    }
    Some(name.to_ascii_lowercase())
}
fn unrestricted(rule: &Value) -> bool {
    rule["invert"] != true
        && rule.as_object().is_some_and(|v| {
            v.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "action"
                        | "outbound"
                        | "inbound"
                        | "domain"
                        | "domain_suffix"
                        | "domain_keyword"
                        | "domain_regex"
                        | "rule_set"
                        | "ip_cidr"
                )
            })
        })
}

#[derive(Default)]
struct Matchers {
    suffix: Vec<String>,
    exact: Vec<String>,
    keyword: usize,
    regex: usize,
    inverted: usize,
    error: String,
}
impl Matchers {
    fn collect(&mut self, rule: &Value) {
        if rule["type"] == "logical" {
            for r in rule.items("rules") {
                self.collect(r);
            }
        } else if rule["invert"] == true {
            if ["domain", "domain_suffix", "domain_keyword", "domain_regex"]
                .iter()
                .any(|k| !rule[*k].is_null())
            {
                self.inverted += 1;
            }
        } else {
            self.suffix.extend(names(&rule["domain_suffix"]));
            self.exact.extend(names(&rule["domain"]));
            self.keyword += many(&rule["domain_keyword"]).len();
            self.regex += many(&rule["domain_regex"]).len();
        }
    }
    fn tags(&mut self, rule: &Value, tags: &mut Vec<String>) {
        if rule["invert"] == true {
            if !rule["rule_set"].is_null() {
                self.inverted += 1;
            }
        } else if rule["type"] == "logical" {
            for r in rule.items("rules") {
                self.tags(r, tags);
            }
        } else {
            tags.extend(names(&rule["rule_set"]));
        }
    }
    fn parse(doc: &Value) -> Self {
        let mut result = Self::default();
        for r in doc.items("rules") {
            result.collect(r);
        }
        result
    }
    fn from_cache(doc: &Value) -> Option<Self> {
        (doc["suffix"].is_array() && doc["exact"].is_array()).then(|| Self {
            suffix: strings(&doc["suffix"]),
            exact: strings(&doc["exact"]),
            keyword: doc.number("keyword", 0) as usize,
            regex: doc.number("regex", 0) as usize,
            inverted: doc.number("inverted", 0) as usize,
            error: String::new(),
        })
    }
    fn save(&self, path: &Path) {
        let body = json!({"suffix":self.suffix,"exact":self.exact,"keyword":self.keyword,"regex":self.regex,"inverted":self.inverted});
        let _ = replace(path, json_text(&body).as_bytes(), 0o600);
    }
}

fn local(def: &Value, used: &mut HashSet<String>) -> std::result::Result<Matchers, String> {
    let path = def.s("path");
    if path.is_empty() || !exists(&path) {
        return Err(format!("rule-set file {path} is missing"));
    }
    if process::base(&path)
        .strip_prefix("empty-")
        .and_then(|s| s.strip_suffix(".json"))
        .is_some_and(|s| !s.is_empty() && lower_hex(s))
    {
        return Err(format!("rule-set {} is not downloaded yet", def.s("tag")));
    }
    if !(def["format"] == "binary" || (def.s("format").is_empty() && path.ends_with(".srs"))) {
        let doc = read_json(&path);
        if !doc.is_object() {
            return Err(format!("rule-set file {path} is not valid JSON"));
        }
        return Ok(Matchers::parse(&doc));
    }
    let dir = cache_dir();
    let cache = hash_file(&path).map(|h| {
        let name = format!("{h}.json");
        used.insert(name.clone());
        dir.join(name)
    });
    if let Some(cached) = cache
        .as_ref()
        .and_then(|p| Matchers::from_cache(&read_json(p)))
    {
        return Ok(cached);
    }
    let _ = fs::create_dir_all(&dir);
    let source = dir.join(format!("decompile-{}.json", std::process::id()));
    let ok = quiet(
        &env_or("PROKOP_SING_BOX_BIN", "sing-box"),
        &[
            "rule-set",
            "decompile",
            &path,
            "-o",
            &source.to_string_lossy(),
        ],
    );
    let doc = if ok { read_json(&source) } else { Value::Null };
    remove_file(source);
    if !ok {
        return Err(format!("could not decompile rule-set {path}"));
    }
    if !doc.is_object() {
        return Err(format!("decompiled rule-set {path} is not valid JSON"));
    }
    let m = Matchers::parse(&doc);
    if let Some(file) = cache {
        m.save(&file);
    }
    Ok(m)
}
fn lower_hex(s: &str) -> bool {
    s.bytes()
        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

pub(super) struct Renderer<'a> {
    route: &'a Value,
    defs: HashMap<String, &'a Value>,
    sets: HashMap<String, Matchers>,
    used: HashSet<String>,
}
struct Rule<'a> {
    index: usize,
    section: Option<&'a str>,
    matched: Matchers,
    tags: Vec<String>,
    clients: &'static str,
}
pub(super) fn sources(rule: &Value, fields: &mut Vec<String>) -> &'static str {
    if rule["type"] == "logical" && rule["mode"] == "and" && rule["invert"] != true {
        let mut kind = "all";
        let mut valid = true;
        for child in rule.items("rules") {
            match sources(child, fields) {
                "limited" => return "limited",
                "excluded" => kind = "excluded",
                "invalid" => valid = false,
                _ => {}
            }
        }
        return if valid { kind } else { "invalid" };
    }
    if [
        "source_ip_cidr",
        "source_mac_address",
        "source_port",
        "source_port_range",
    ]
    .iter()
    .all(|k| rule[*k].is_null())
    {
        return "all";
    }
    if rule["invert"] != true {
        return "limited";
    }
    if let Some(map) = rule.as_object() {
        if map.len() == 2 && !rule["source_mac_address"].is_null() {
            return "excluded";
        }
        if map
            .keys()
            .any(|k| !matches!(k.as_str(), "source_ip_cidr" | "invert"))
        {
            return "invalid";
        }
    }
    fields.extend(names(&rule["source_ip_cidr"]));
    "excluded"
}

fn bump(doc: &mut Value, key: &str, n: usize) {
    doc[key] = (doc[key].as_u64().unwrap_or_default() + n as u64).into();
}
fn count(doc: &mut Value, section: &str, key: &str, n: usize) {
    bump(doc, key, n);
    bump(&mut doc["sections"][section], key, n);
}
fn error(mut doc: Value, message: &str) -> Value {
    doc["error"] = message.into();
    doc
}
impl<'a> Renderer<'a> {
    pub fn new(config: &'a Value) -> Self {
        let route = &config["route"];
        let defs = route
            .items("rule_set")
            .iter()
            .filter(|d| !d.s("tag").is_empty())
            .map(|d| (d.s("tag"), d))
            .collect();
        Self {
            route,
            defs,
            sets: HashMap::new(),
            used: HashSet::new(),
        }
    }
    fn load(&mut self, tag: &str) {
        if self.sets.contains_key(tag) {
            return;
        }
        let m = match self.defs.get(tag) {
            None => Err(format!("rule-set {tag} is not defined")),
            Some(d) if d["type"] == "inline" => Ok(Matchers::parse(d)),
            Some(d) if d["type"] == "local" => local(d, &mut self.used),
            _ => Err(format!("rule-set {tag} is not available locally")),
        };
        self.sets.insert(
            tag.into(),
            m.unwrap_or_else(|error| Matchers {
                error,
                ..Matchers::default()
            }),
        );
    }
    fn parts<'b>(&'b self, r: &'b Rule<'_>) -> impl Iterator<Item = &'b Matchers> {
        std::iter::once(&r.matched).chain(r.tags.iter().filter_map(|tag| self.sets.get(tag)))
    }
    pub fn prune(&self) {
        for entry in fs::read_dir(cache_dir()).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name
                .strip_suffix(".json")
                .is_some_and(|s| s.len() == 32 && lower_hex(s))
                && !self.used.contains(name)
            {
                remove_file(entry.path());
            }
        }
    }
    fn relevant<'b>(
        &mut self,
        tags: &HashMap<String, &'b str>,
        skip: &HashSet<usize>,
    ) -> Vec<Rule<'b>> {
        let rules = self.route.items("rules");
        let Some(end) = rules
            .iter()
            .enumerate()
            .rposition(|(i, r)| !skip.contains(&i) && tags.contains_key(&r.s("outbound")))
        else {
            return vec![];
        };
        let mut result = Vec::new();
        for (i, rule) in rules[..=end].iter().enumerate() {
            if skip.contains(&i)
                || !(matches!(rule.s("action").as_str(), "route" | "reject")
                    || (rule.s("action").is_empty() && !rule["outbound"].is_null()))
            {
                continue;
            }
            let section = tags.get(&rule.s("outbound")).copied();
            if section.is_none() && !unrestricted(rule) {
                continue;
            }
            let mut matched = Matchers::default();
            matched.collect(rule);
            let mut sets = Vec::new();
            matched.tags(rule, &mut sets);
            for name in &sets {
                self.load(name);
            }
            result.push(Rule {
                index: i,
                section,
                matched,
                tags: sets,
                clients: sources(rule, &mut Vec::new()),
            });
        }
        result
    }

    pub fn render(
        &mut self,
        protected: &[String],
        optional: &[String],
        skip: &HashSet<usize>,
        attribute: bool,
    ) -> Value {
        let mut report = json!({"ok":false,"error":"","content":"","domains":0,"exceptions":0,"shadowed":0,"invalid":0,
            "uncovered_keyword":0,"uncovered_regex":0,"uncovered_inverted":0,"client_limited":0,"excluded_devices":0,
            "unreadable":0,"unreadable_error":"","sections":{}});
        if attribute {
            report["blocked_by"] = json!({});
        }
        if !self.route["rules"].is_array() {
            return error(report, "sing-box config has no route rules");
        }
        let mut tags = HashMap::new();
        for name in protected {
            tags.insert(out_tag(name), name.as_str());
            report["sections"][name] =
                json!({"domains":0,"uncovered":0,"client_limited":0,"excluded_devices":0});
        }
        let rules = self.relevant(&tags, skip);
        let mut first: HashMap<Rc<str>, (usize, &str)> = HashMap::new();
        let mut order = Vec::new();
        for r in &rules {
            let Some(section) = r.section else {
                continue;
            };
            if let Some(m) = self.parts(r).find(|m| !m.error.is_empty()) {
                if !optional.iter().any(|s| s == section) {
                    return error(report, &m.error);
                }
                bump(&mut report, "unreadable", 1);
                if report["unreadable_error"] == "" {
                    report["unreadable_error"] = m.error.as_str().into();
                }
            }
            for m in self.parts(r) {
                let total = m.suffix.len() + m.exact.len();
                match r.clients {
                    "limited" => {
                        count(&mut report, section, "client_limited", total);
                        continue;
                    }
                    "excluded" | "invalid" => {
                        count(&mut report, section, "excluded_devices", total)
                    }
                    _ => {}
                }
                bump(&mut report, "uncovered_keyword", m.keyword);
                bump(&mut report, "uncovered_regex", m.regex);
                bump(&mut report, "uncovered_inverted", m.inverted);
                bump(
                    &mut report["sections"][section],
                    "uncovered",
                    m.keyword + m.regex + m.inverted,
                );
            }
            if r.clients == "limited" {
                continue;
            }
            for name in self
                .parts(r)
                .flat_map(|m| &m.suffix)
                .chain(self.parts(r).flat_map(|m| &m.exact))
            {
                let Some(domain) = normalized(name) else {
                    bump(&mut report, "invalid", 1);
                    continue;
                };
                if !first.contains_key(domain.as_str()) {
                    let domain = Rc::<str>::from(domain);
                    first.insert(domain.clone(), (r.index, section));
                    order.push(domain);
                }
            }
        }
        // Ignore unrelated bypass lists and never let a later route punch
        // a hole in the protected set. Only suffix matches cover a subtree.
        let covering: HashSet<_> = order.iter().flat_map(|d| ancestors(d)).collect();
        let mut earlier = BTreeMap::new();
        for r in rules.iter().filter(|r| r.section.is_none()) {
            if self.parts(r).any(|m| !m.error.is_empty()) {
                continue;
            }
            for name in self.parts(r).flat_map(|m| &m.suffix) {
                let Some(domain) = normalized(name) else {
                    continue;
                };
                if covering.contains(domain.as_str())
                    || ancestors(&domain).skip(1).any(|s| first.contains_key(s))
                {
                    earlier.entry(domain).or_insert(r.index);
                }
            }
        }
        drop(covering);
        let mut blocked = HashMap::new();
        let mut content = String::from(
            "# Prokop VPN kill-switch: protected domains resolve only through Prokop.\n",
        );
        for domain in order {
            let (index, section) = first[&domain];
            if ancestors(&domain).any(|s| earlier.get(s).is_some_and(|seen| *seen < index)) {
                bump(&mut report, "shadowed", 1);
                continue;
            }
            if attribute {
                report["blocked_by"][domain.as_ref()] = section.into();
            }
            count(&mut report, section, "domains", 1);
            content.push_str("server=/");
            content.push_str(&domain);
            content.push_str("/\n");
            blocked.insert(domain, index);
        }
        drop(first);
        for (domain, index) in earlier {
            if ancestors(&domain)
                .skip(1)
                .any(|s| blocked.get(s).is_some_and(|seen| index < *seen))
            {
                content.push_str("server=/");
                content.push_str(&domain);
                content.push_str("/#\n");
                bump(&mut report, "exceptions", 1);
            }
        }
        report["ok"] = true.into();
        report["content"] = content.into();
        report
    }
}

pub(super) fn fixture(args: &[&str]) -> Result<u8> {
    let config = read_json(arg(args, 1));
    let names = arg(args, 2)
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut report = Renderer::new(&config).render(&names, &[], &HashSet::new(), false);
    let path = arg(args, 3);
    if report.on("ok") && !path.is_empty() {
        checked_file(path, report["content"].as_str().unwrap_or_default())?;
    }
    remove(&mut report, "content");
    println!("{}", json_text(&report));
    Ok(u8::from(!report.on("ok")))
}
