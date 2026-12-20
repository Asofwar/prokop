//! An excluded device only loses the blocks of the rules exempting it.
//! Re-rendering with those rules omitted preserves overlaps and precedence.
use super::*;
use crate::router::network::Network;
struct Group {
    skip: HashSet<usize>,
    sections: Vec<String>,
    sources: Vec<String>,
}
fn groups(config: &Value, sections: &[Value]) -> (Vec<Group>, usize) {
    let tags = names(sections, exempted)
        .into_iter()
        .map(|name| (out_tag(&name), name))
        .collect::<HashMap<_, _>>();
    if tags.is_empty() {
        return (vec![], 0);
    }
    let mut entries = BTreeMap::new();
    let mut invalid = HashSet::new();
    let mut excluding = vec![];
    for (i, rule) in config["route"].items("rules").iter().enumerate() {
        let Some(section) = tags.get(&rule.s("outbound")) else {
            continue;
        };
        let mut values = vec![];
        if render::sources(rule, &mut values) != "excluded" || values.is_empty() {
            continue;
        }
        let mut nets = vec![];
        for value in values {
            if let Some(net) = Network::parse(&value) {
                entries.insert(net.text.clone(), net.clone());
                nets.push(net);
            } else {
                invalid.insert(value);
            }
        }
        excluding.push((i, section, nets));
    }
    let mut groups = BTreeMap::new();
    for (text, net) in entries {
        let mut skip = HashSet::new();
        let mut indices = vec![];
        let mut sections = vec![];
        for (i, section, nets) in &excluding {
            if nets.iter().any(|n| n.contains(&net)) {
                skip.insert(*i);
                indices.push(i.to_string());
                if !sections.contains(*section) {
                    sections.push((*section).clone());
                }
            }
        }
        groups
            .entry(indices.join(","))
            .or_insert_with(|| Group {
                skip,
                sections,
                sources: vec![],
            })
            .sources
            .push(text);
    }
    (groups.into_values().collect(), invalid.len())
}
fn changes(
    config: &Value,
    sections: &[Value],
    protected: &[String],
    renderer: &mut render::Renderer<'_>,
    main: &Value,
) -> (Vec<Value>, Vec<String>) {
    let (groups, invalid) = groups(config, sections);
    let mut updates = vec![];
    let mut warnings = vec![];
    let mut beyond = 0;
    if invalid > 0 {
        warnings.push(format!("{invalid} excluded device addresses of sections that exempt their excluded devices cannot be read; those devices stay blocked through DNS while Prokop is stopped"));
    }
    if groups.is_empty() {
        return (updates, warnings);
    }
    let content = main["content"].as_str().unwrap_or_default();
    let original: HashSet<_> = content.lines().collect();
    for g in groups {
        if updates.len() > MAX_GROUPS {
            beyond += g.sources.len();
            continue;
        }
        let rendered = renderer.render(protected, &[], &g.skip, false);
        if !rendered.on("ok") {
            continue;
        }
        let body = rendered["content"].as_str().unwrap_or_default();
        let other: HashSet<_> = body.lines().collect();
        let added = body
            .lines()
            .filter(|s| !original.contains(s))
            .collect::<Vec<_>>();
        let removed = content
            .lines()
            .filter(|s| !other.contains(s))
            .collect::<Vec<_>>();
        if added.is_empty() && removed.is_empty() {
            continue;
        }
        if updates.len() == MAX_GROUPS {
            beyond += g.sources.len();
        }
        updates.push(
            json!({"sections":g.sections,"sources":g.sources,"removed":removed,"added":added}),
        );
    }
    if updates.len() > MAX_GROUPS {
        warnings.push(format!("the excluded devices form more than {MAX_GROUPS} groups with different blocked names, only {MAX_GROUPS} get their own resolver; {beyond} device addresses stay blocked through DNS while Prokop is stopped"));
        updates.truncate(MAX_GROUPS);
    }
    (updates, warnings)
}

fn account(main: &mut Value, groups: &[Value]) {
    let mut unblocked = HashMap::<String, HashSet<&str>>::new();
    for group in groups {
        for line in group.items("removed") {
            let Some(name) = line
                .as_str()
                .and_then(|s| s.strip_prefix("server=/"))
                .and_then(|s| s.strip_suffix('/'))
            else {
                continue;
            };
            let Some(section) = main["blocked_by"][name].as_str() else {
                continue;
            };
            if group.items("sections").iter().any(|s| s == section) {
                unblocked.entry(section.into()).or_default().insert(name);
            }
        }
    }
    for (name, names) in unblocked {
        let section = &mut main["sections"][&name];
        let count = names.len() as i64;
        let blocked = section.number("excluded_devices", 0);
        let moved = count.min(blocked);
        section["excluded_exempt"] = count.into();
        section["excluded_devices"] = (blocked - moved).into();
        main["excluded_devices"] = (main.number("excluded_devices", 0) - moved).into();
        main["excluded_exempt"] = (main.number("excluded_exempt", 0) + count).into();
    }
}
impl Switch<'_> {
    pub(super) fn sync_exempt(
        &self,
        data: &Value,
        config: &Value,
        protected: &[String],
        renderer: &mut render::Renderer<'_>,
        main: &mut Value,
    ) {
        let sections = data.items("sections");
        let (groups, mut warnings) = changes(config, sections, protected, renderer, main);
        let mut stored = false;
        if !groups.is_empty() {
            if let Some(md5) = hash_file(&self.blocked.to_string_lossy()) {
                let mut record = json!({"format":1,"fingerprint":fingerprint(sections),"blocked_md5":md5,
                    "intercept":data["settings"].on("__intercept"),"groups":groups});
                if let Ok(sig) = hash_data(&json_text(&record)) {
                    record["sig"] = sig.as_str().into();
                    stored = save(&self.exempt, &(json_text(&record) + "\n"));
                    if stored {
                        main["exempt_groups"] = groups.len().into();
                        main["exempt_sig"] = sig.into();
                        account(main, &groups);
                    }
                }
            }
        }
        if !stored {
            if !discard(&self.exempt) {
                warnings.push(format!("could not remove {}", self.exempt.display()));
            }
            if !groups.is_empty() {
                warnings.push("could not save the block lists of excluded devices; they stay blocked through DNS while Prokop is stopped".into());
            }
        }
        if !warnings.is_empty() {
            main["exempt_warnings"] = json!(warnings);
        }
        remove(main, "blocked_by");
    }
    pub(super) fn valid_exempt(&self) -> Option<Value> {
        let data = read_json(&self.exempt);
        if data["format"] != 1 || data.items("groups").is_empty() || !valid_hash(&data.s("sig")) {
            return None;
        }
        (data["sig"] == read_json(&self.state)["dns"]["exempt_sig"]).then_some(data)
    }
}
