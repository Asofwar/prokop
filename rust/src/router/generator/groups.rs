use super::*;
use nodes::Pool;
use regex_lite::Regex;

pub(super) fn seed(fixture: bool) -> String {
    let preset = env_or("PROKOP_URLTEST_START_SEED", "");
    if !preset.trim().is_empty() {
        return preset.trim().into();
    }
    let state = env_or("PROKOP_RUNTIME_STATE_DIR", "");
    let mut path = env_or("PROKOP_URLTEST_SEED_FILE", "");
    if path.is_empty() && (!fixture || !state.is_empty()) {
        path = format!(
            "{}/urltest-seed",
            env_or("PROKOP_RUNTIME_STATE_DIR", "/var/run/prokop")
        );
    }
    let valid = |v: &str| {
        (8..=64).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let current = fs::read_to_string(&path).unwrap_or_default();
    if valid(current.trim()) {
        return current.trim().to_owned();
    }
    let uuid = fs::read_to_string("/proc/sys/kernel/random/uuid").unwrap_or_default();
    if !path.is_empty() && valid(uuid.trim()) {
        let _ = replace(Path::new(&path), uuid.as_bytes(), 0o600);
    }
    uuid.trim().to_owned()
}

pub(super) fn rotate(tags: &mut Value, seed: &str, group: &str) {
    if seed.is_empty() {
        return;
    }
    let Some(a) = tags.as_array_mut().filter(|a| a.len() > 1) else {
        return;
    };
    let hash = format!("{seed}:{group}")
        .bytes()
        .fold(2166136261u32, |hash, c| {
            hash.wrapping_mul(33).wrapping_add(c as u32)
        });
    let offset = hash as usize % a.len();
    a.rotate_left(offset);
}

pub(super) fn url_tag(name: &str, id: &str) -> String {
    if id == "urltest" {
        out_tag(&format!("{name}-urltest"))
    } else {
        out_tag(&format!("{name}-urltest-{id}"))
    }
}

pub(super) fn priority_tag(name: &str, id: &str) -> String {
    out_tag(&format!("{name}-priority-{id}"))
}

pub(super) fn needs_country(data: &Value) -> bool {
    data.items("urltests")
        .iter()
        .chain(data.items("groups").iter().flat_map(|g| g.items("levels")))
        .any(looks_up_country)
}

pub(super) fn looks_up_country(v: &Value) -> bool {
    let mode = v.s("filter_mode");
    !v.on("direct")
        && v["detect_server_country"] == "country_is"
        && (matches!(mode.as_str(), "include" | "mixed")
            && !v.items("include_countries").is_empty()
            || matches!(mode.as_str(), "exclude" | "mixed")
                && !v.items("exclude_countries").is_empty())
}

fn flag(input: &str) -> String {
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if ('🇦'..='🇿').contains(&c) {
            if let Some(&d) = chars.peek().filter(|&&d| ('🇦'..='🇿').contains(&d)) {
                return [c, d]
                    .iter()
                    .map(|&ch| char::from(b'A' + (ch as u32 - '🇦' as u32) as u8))
                    .collect();
            }
        }
    }
    String::new()
}

struct Filter {
    include: bool,
    use_flags: bool,
    names: HashSet<String>,
    countries: HashSet<String>,
    patterns: Vec<Regex>,
    parameters: bool,
    attributes: [HashSet<String>; 3],
    has_base: bool,
}
pub(super) const ATTRIBUTES: [&str; 3] = ["protocols", "transports", "securities"];
impl Filter {
    fn new(group: &Value, include: bool) -> Self {
        let side = if include { "include" } else { "exclude" };
        let selected = |key: &str| strings(&group[format!("{side}_{key}")]);
        let names: HashSet<_> = selected("outbounds").into_iter().collect();
        let countries: HashSet<_> = selected("countries")
            .into_iter()
            .filter(|v| v.len() == 2)
            .map(|s| s.to_ascii_uppercase())
            .collect();
        let patterns = selected("regex");
        let has_base = !names.is_empty() || !countries.is_empty() || !patterns.is_empty();
        Self {
            include,
            use_flags: group["detect_server_country"] == "flag_emoji",
            names,
            countries,
            patterns: patterns
                .iter()
                .filter(|p| !p.is_empty())
                .filter_map(|p| Regex::new(p).ok())
                .collect(),
            parameters: group.on(&format!("{side}_proxy_parameters")),
            attributes: ATTRIBUTES.map(|key| {
                selected(key)
                    .iter()
                    .map(|v| v.to_ascii_lowercase())
                    .collect()
            }),
            has_base,
        }
    }
    fn matches(&self, tag: &str, metadata: &Value, current: &HashSet<String>) -> bool {
        let name = display(metadata, tag);
        let country = if self.use_flags {
            flag(&name)
        } else {
            metadata["countries"].s(tag).to_ascii_uppercase()
        };
        let base = self.names.contains(&name)
            || self.patterns.iter().any(|p| p.is_match(&name))
            || self.countries.contains(&country)
            || metadata["filterNames"]
                .items(tag)
                .iter()
                .filter_map(Value::as_str)
                .any(|n| !current.contains(n) && self.names.contains(n));
        if !self.parameters {
            return base;
        }
        let mut attrs = ATTRIBUTES
            .iter()
            .zip(&self.attributes)
            .filter(|(_, a)| !a.is_empty())
            .map(|(k, a)| a.contains(&metadata[*k].s(tag).to_ascii_lowercase()));
        if self.include {
            (base || !self.has_base) && attrs.all(|v| v)
        } else {
            base || attrs.any(|v| v)
        }
    }
}

pub(super) fn display(meta: &Value, tag: &str) -> String {
    let name = meta["names"].s(tag);
    if name.is_empty() {
        tag.to_owned()
    } else {
        name
    }
}

/// What a group or a Priority level does with a node.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Fate {
    Member,
    NotSelected,
    Excluded,
    Duplicate,
    HigherLevel,
}

/// The fate of every candidate, in their order. The configuration takes the
/// members; the preview of the rule editor (preview.rs) shows the others too.
pub(super) fn sorted(group: &Value, pool: &Pool) -> Vec<(String, Fate)> {
    if group.on("direct") {
        return vec![("direct-out".into(), Fate::Member)];
    }
    let meta = &pool.state["outboundMetadata"];
    let current = pool.candidates.iter().map(|n| display(meta, n)).collect();
    let mode = group.s("filter_mode");
    let include = matches!(mode.as_str(), "include" | "mixed").then(|| Filter::new(group, true));
    let exclude = matches!(mode.as_str(), "exclude" | "mixed").then(|| Filter::new(group, false));
    let mut seen = HashSet::new();
    let hit = |f: &Option<Filter>, n: &str| f.as_ref().map(|f| f.matches(n, meta, &current));
    pool.candidates
        .iter()
        .map(|n| {
            let fate = if hit(&include, n) == Some(false) {
                Fate::NotSelected
            } else if hit(&exclude, n) == Some(true) {
                Fate::Excluded
            } else if !seen.insert(meta["aliases"].opt(n, n)) {
                Fate::Duplicate
            } else {
                Fate::Member
            };
            (n.clone(), fate)
        })
        .collect()
}

/// A node belongs to the first level that takes it.
pub(super) fn sorted_level(
    level: &Value,
    pool: &Pool,
    assigned: &mut HashSet<String>,
) -> Vec<(String, Fate)> {
    let mut nodes = sorted(level, pool);
    for (node, fate) in &mut nodes {
        if *fate == Fate::Member && !assigned.insert(node.clone()) {
            *fate = Fate::HigherLevel;
        }
    }
    nodes
}

fn members(nodes: Vec<(String, Fate)>) -> Vec<String> {
    nodes
        .into_iter()
        .filter(|(_, fate)| *fate == Fate::Member)
        .map(|(node, _)| node)
        .collect()
}

impl Generator<'_> {
    pub(super) fn override_group(&self, out: &mut Value, name: &str, tag: &str) {
        Self::apply_override(self.overrides, out, name, tag);
    }
    fn apply_override(rows: &[Value], out: &mut Value, name: &str, tag: &str) {
        if let Some(o) = rows.iter().find(|o| o["rule"] == name && o["tag"] == tag) {
            set(out, "url", o.s("testing_url"));
            set(out, "interval", o.s("check_interval"));
            set(
                out,
                "tolerance",
                config::urltest::tolerance(&o.s("tolerance")).unwrap_or(0),
            );
            set(out, "idle_timeout", o.s("idle_timeout"));
            set(
                out,
                "interrupt_exist_connections",
                o.opt("interrupt_exist_connections", "1") == "1",
            );
        }
    }

    fn urltest(&mut self, name: &str, g: &Value, pool: &mut Pool) -> Result<(String, Vec<String>)> {
        let members = members(sorted(g, pool));
        let id = url_tag(name, &g.s("id"));
        let display = g.s("display_name");
        if members.is_empty() {
            return Err(invalid(format!("URLTest group '{display}' in rule '{name}' has no usable proxy outbounds after filtering")));
        }
        let mut interval = g.s("check_interval");
        if interval.is_empty() {
            interval = "3m".into()
        }
        let mut idle = g.s("idle_timeout");
        if idle.is_empty() && duration(&interval).is_some_and(|n| n > 1800.) {
            idle = interval.clone();
        }
        let mut v = json!({"type":"urltest","tag":id,"outbounds":members,"url":g["testing_url"],"interval":interval,"tolerance":config::urltest::tolerance(&g.s("tolerance")).unwrap_or(0),"interrupt_exist_connections":g["interrupt_exist_connections"]});
        if !idle.is_empty() {
            v["idle_timeout"] = idle.into();
        }
        self.override_group(&mut v, name, &id);
        pool.remember(&v, &display);
        pool.remember_group(&v, &display);
        self.push("outbounds", v);
        Ok((id, members))
    }

    fn priority(
        &mut self,
        name: &str,
        group: &Value,
        check: &Value,
        pool: &mut Pool,
    ) -> Result<(String, Vec<String>)> {
        let group_id = group.s("id");
        let id = priority_tag(name, &group_id);
        let display = group.s("display_name");
        let mut assigned = HashSet::new();
        let mut members = vec![];
        let mut levels = vec![];
        for level in group.items("levels") {
            let out = self::members(sorted_level(level, pool, &mut assigned));
            levels.push(json!({"id":level["id"],"displayName":level["display_name"],"order":level.number("order",0),"direct":level["direct"],"filter_mode":level["filter_mode"],"detect_server_country":level["detect_server_country"],"outbounds":out}));
            members.extend(out);
        }
        if members.is_empty() {
            return Err(invalid(format!("Priority group '{display}' in rule '{name}' has no usable proxy outbounds after filtering")));
        }
        let v = json!({"type":"selector","tag":id,"outbounds":members,"default":members[0],"interrupt_exist_connections":group["interrupt_exist_connections"]});
        let mut port = 0;
        let mut probe = String::new();
        if group.on("payload_check") || check.is_object() {
            if self.priority_probes.len() >= 16 {
                return Err(invalid("at most 16 priority groups can check payload"));
            }
            port = 4580 + self.priority_probes.len() as i64;
            probe = format!("{id}-probe");
            self.priority_probes.push((
                tag(&format!("probe-{name}-{group_id}"), "in"),
                probe.clone(),
                port,
            ));
            self.push("outbounds",json!({"type":"selector","tag":probe,"outbounds":members,"default":members[0],"interrupt_exist_connections":true}));
        }
        pool.remember(&v, &display);
        let mut data = json!({"id":group_id,"tag":id,"section":name,"displayName":display});
        for k in [
            "health_url",
            "active_check_interval",
            "check_timeout",
            "recovery_check_interval",
            "recovery_success_threshold",
            "pick_fastest",
            "switch_to_faster_same_priority",
            "fastest_check_interval",
            "interrupt_exist_connections",
            "pin_dashboard",
            "payload_check",
        ] {
            data[k] = group[k].clone();
        }
        data["app_check"] = check.clone();
        data["probe_tag"] = probe.into();
        data["probe_port"] = port.into();
        data["outbounds"] = json!(members);
        data["levels"] = levels.into();
        pool.state["priorityGroups"][&id] = data;
        self.push("outbounds", v);
        Ok((id, members))
    }

    pub(super) fn selector(&mut self, s: &Value, pool: &mut Pool) -> Result<()> {
        let name = s.s(".name");
        let id = out_tag(&name);
        let data = &s["__inputs"];
        let check = &data["app_check"];
        let mut by_display = json!({});
        let mut tags = Vec::new();
        let mut test = None;
        for group in data.items("urltests") {
            let (tag, members) = self.urltest(&name, group, pool)?;
            if test.is_none() {
                test = Some(tag.clone());
            }
            tags.push(tag);
            array(&mut by_display[group.s("display_name")])
                .extend(members.into_iter().map(Value::String));
        }
        for group in data.items("groups") {
            let (tag, members) = self.priority(&name, group, check, pool)?;
            tags.push(tag);
            array(&mut by_display[group.s("display_name")])
                .extend(members.into_iter().map(Value::String));
        }
        let mut seen = HashSet::new();
        let mut members: Vec<_> = by_display
            .as_object()
            .into_iter()
            .flat_map(|o| o.values())
            .flat_map(strings)
            .filter(|v| seen.insert(v.clone()))
            .collect();
        if members.is_empty() {
            members.clone_from(&pool.visible);
        }
        let mut default = tags
            .first()
            .or(members.first())
            .ok_or_else(|| {
                invalid("configured URLTest and Priority groups produced no usable outbounds")
            })?
            .clone();
        let forced = s.s("scenario_group");
        if !forced.is_empty() {
            if !tags.contains(&forced) {
                return Err(invalid(format!(
                    "Scenario group is unavailable in rule {name}"
                )));
            }
            members = vec![forced.clone()];
            default = forced;
        } else {
            members.extend(tags);
            if let Some(t) = test.filter(|_| s.on("pin_guard")) {
                pool.state["pinGuard"] = json!({"section":name,"selector":id,"fallback":t,"url":pool.state["urltestGroups"][&t].s("url")});
            }
        }
        self.push("outbounds",json!({"type":"selector","tag":id,"outbounds":members,"default":default,"interrupt_exist_connections":true}));
        if (s.on("node_probe") || s.on("pin_guard") && check.is_object())
            && !pool.visible.is_empty()
        {
            if self.node_probes.len() >= 16 {
                return Err(invalid("at most 16 rules can have a node probe"));
            }
            let inbound = tag(&format!("node-probe-{name}"), "in");
            let port = 4620 + self.node_probes.len() as i64;
            let probe = format!("{id}-probe");
            pool.state["nodeProbe"] =
                json!({"section":name,"tag":probe,"inbound":inbound,"port":port});
            self.node_probes.push((inbound, probe.clone(), port));
            self.push("outbounds",json!({"type":"selector","tag":probe,"outbounds":pool.visible,"interrupt_exist_connections":true}));
            if check.is_object() && pool.state["pinGuard"].is_object() {
                pool.state["pinGuard"]["appCheck"] = check.clone();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_reassigned_name_only_matches_its_current_owner() {
        let metadata = json!({"names":{"fresh":"Berlin #1","renamed":"Berlin #2"},"filterNames":{"renamed":["Berlin #1"]}});
        let mut names = HashSet::from(["Berlin #1".to_owned(), "Berlin #2".to_owned()]);
        let filter = Filter::new(&json!({"include_outbounds":["Berlin #1"]}), true);
        assert!(filter.matches("fresh", &metadata, &names));
        assert!(!filter.matches("renamed", &metadata, &names));
        let second = Filter::new(&json!({"include_outbounds":["Berlin #2"]}), true);
        assert!(second.matches("renamed", &metadata, &names));
        names.remove("Berlin #1");
        assert!(filter.matches("renamed", &metadata, &names));
    }
    #[test]
    fn a_urltest_override_is_scoped_to_its_rule_and_tag() {
        let entries = [
            json!({"rule":"main","tag":"group","testing_url":"https://example.com/generate_204","check_interval":"70s","tolerance":"175","idle_timeout":"30m","interrupt_exist_connections":"1"}),
        ];
        let original = json!({"type":"urltest","url":"source","interval":"3m","tolerance":50,"idle_timeout":"30m","interrupt_exist_connections":false});
        let mut route = original.clone();
        Generator::apply_override(&entries, &mut route, "other", "group");
        Generator::apply_override(&entries, &mut route, "main", "other");
        assert_eq!(route, original);
        Generator::apply_override(&entries, &mut route, "main", "group");
        assert_eq!(
            route,
            json!({"type":"urltest","url":"https://example.com/generate_204","interval":"70s","tolerance":175,"idle_timeout":"30m","interrupt_exist_connections":true})
        );
    }
}
