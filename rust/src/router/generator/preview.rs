//! The nodes an unsaved URLTest or Priority group of the rule editor would
//! take (issue #37). Sorts the nodes of the applied configuration with the
//! code that builds it. Reads the section cache and nothing else: no UCI, no
//! network, so a country nobody looked up yet stays unknown.
use super::*;
use groups::{Fate, ATTRIBUTES};
use nodes::Pool;

/// Conditions that are filled in but do nothing, with the setting to blame.
fn inactive(level: &Value) -> Value {
    let mode = level.s("filter_mode");
    let mut found = json!({});
    for side in ["include", "exclude"] {
        let used = mode == side || mode == "mixed";
        for key in ["countries", "outbounds", "regex"]
            .into_iter()
            .chain(ATTRIBUTES)
        {
            let name = format!("{side}_{key}");
            if level.items(&name).is_empty() {
                continue;
            }
            let reason = if level.on("direct") {
                "direct"
            } else if !used {
                "mode"
            } else if ATTRIBUTES.contains(&key) && !level.on(&format!("{side}_proxy_parameters")) {
                "toggle"
            } else {
                continue;
            };
            found[name] = reason.into();
        }
    }
    found
}

fn preview(rule: &str, input: &Value) -> std::result::Result<Value, (&'static str, String)> {
    let priority = input["kind"] == "priority";
    let wrong = |text: &str| ("invalid_input", text.to_owned());
    if !priority && input["kind"] != "urltest" {
        return Err(wrong("The kind of the group is urltest or priority"));
    }
    // The name of the rule is part of a file name.
    if rule.is_empty() || !rule.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(wrong("The rule has no such name"));
    }
    let group = input.s("group");
    let mut levels = Vec::new();
    for raw in input.items("levels") {
        let mut level = schema::filters(&raw.s("id"), raw, None, priority);
        level["direct"] = (priority && raw.on("direct")).into();
        if !level.on("direct") {
            validation::level(&level, rule, &group).map_err(|e| ("invalid_filter", e))?;
        }
        levels.push(level);
    }
    let state = read_json(
        Path::new(&runtime_file("PROKOP_SECTION_CACHE_DIR", "section-cache"))
            .join(format!("{rule}.json")),
    );
    let candidates = strings(&state["urltestCandidateTags"]);
    if candidates.is_empty() {
        return Ok(json!({"success":true,"cached":false}));
    }
    let pool = Pool {
        state,
        visible: vec![],
        candidates,
    };
    let meta = &pool.state["outboundMetadata"];
    let position: HashMap<_, _> = pool.candidates.iter().zip(0usize..).collect();
    let numbers = |tags: &Value| -> Vec<usize> {
        strings(tags)
            .iter()
            .filter_map(|tag| position.get(tag).copied())
            .collect()
    };
    let applied = &pool.state["priorityGroups"][groups::priority_tag(rule, &group)];
    let mut assigned = HashSet::new();
    let mut out = Vec::new();
    for level in &levels {
        let id = level.s("id");
        let before = if priority {
            applied
                .items("levels")
                .iter()
                .find(|l| l["id"] == level["id"])
        } else {
            Some(&pool.state["urltestGroups"][groups::url_tag(rule, &id)])
        }
        .map(|l| &l["outbounds"])
        .filter(|tags| tags.is_array());
        let unknown =
            |node: &str| groups::looks_up_country(level) && meta["countries"].s(node).is_empty();
        let mut after = Vec::new();
        let mut left_out = json!({});
        for (node, fate) in groups::sorted_level(level, &pool, &mut assigned) {
            let Some(&number) = position.get(&node) else {
                continue;
            };
            let reason = match fate {
                Fate::Member => {
                    after.push(number);
                    continue;
                }
                Fate::NotSelected if unknown(&node) => "country_unknown",
                Fate::NotSelected => "not_selected",
                Fate::Excluded => "excluded",
                Fate::Duplicate => "duplicate",
                Fate::HigherLevel => "higher_level",
            };
            array(&mut left_out[reason]).push(number.into());
        }
        out.push(json!({
            "name": level["display_name"], "direct": level["direct"],
            "before": before.map(numbers), "after": after, "left_out": left_out,
            "unknown_countries": pool.candidates.iter().filter(|n| unknown(n)).count(),
            "inactive": inactive(level),
        }));
    }
    let names: Vec<_> = pool
        .candidates
        .iter()
        .map(|tag| groups::display(meta, tag))
        .collect();
    // Levels name the nodes by their position here: rpcd returns at most
    // 256 KB, and a subscription has up to 500 nodes.
    Ok(json!({"success":true,"cached":true,"nodes":names,"levels":out}))
}

pub(in crate::router) fn action(_: &Router, args: &[&str]) -> Result<u8> {
    let input = serde_json::from_str(arg(args, 2)).unwrap_or_default();
    let reply = preview(arg(args, 1), &input)
        .unwrap_or_else(|(error, text)| json!({"success":false,"error":error,"message":text}));
    println!("{}", json_text(&reply));
    Ok(u8::from(reply["success"] != true))
}
