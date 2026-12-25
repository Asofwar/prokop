use super::*;
use std::collections::HashSet;

fn choices() -> String {
    env_or(
        "PROKOP_SELECTOR_CHOICES_FILE",
        "/etc/prokop/selector-choices.json",
    )
}
fn valid(name: &str) -> bool {
    !name.is_empty() && name.len() <= 512
}
pub(super) fn saved() -> Value {
    let mut result = read_json(choices());
    if let Some(o) = result.as_object_mut() {
        o.retain(|group, tag| valid(group) && tag.as_str().is_some_and(valid));
        result
    } else {
        json!({})
    }
}
fn save(kept: &mut Value) {
    if let Some(obj) = kept.as_object_mut() {
        let discard: Vec<_> = obj
            .keys()
            .take(obj.len().saturating_sub(256))
            .cloned()
            .collect();
        for key in discard {
            obj.shift_remove(&key);
        }
    }
    let _ = private_json(choices(), kept);
}
pub(in crate::router) fn remember(group: &str, tag: &str) {
    if !valid(group) || !valid(tag) {
        return;
    }
    let mut kept = saved();
    if kept[group] == tag {
        return;
    }
    remove(&mut kept, group);
    kept[group] = tag.into();
    save(&mut kept)
}
pub(in crate::router) fn selectable(proxy: &Value, tag: &str) -> bool {
    !tag.is_empty()
        && proxy.s("type").eq_ignore_ascii_case("selector")
        && proxy.items("all").iter().any(|v| text(v) == tag)
}
fn snapshot(payload: &Value) -> Value {
    let mut state = json!({});
    for (group, proxy) in payload["proxies"].as_object().into_iter().flatten() {
        let tag = proxy.s("now");
        if selectable(proxy, &tag) {
            state[group] = tag.into()
        }
    }
    state
}
fn pairs(state: &Value, payload: &Value) -> Vec<Value> {
    let mut out = vec![];
    for (group, tag) in state.as_object().into_iter().flatten() {
        let proxy = &payload["proxies"][group];
        let chosen = text(tag);
        if !group.is_empty() && selectable(proxy, &chosen) && proxy.s("now") != chosen {
            out.push(json!({"group":group,"proxy":chosen}));
        }
    }
    out
}
impl Lifecycle<'_> {
    fn proxies(&self) -> Value {
        clash(self.router, &["get_proxies", "", "", ""]).unwrap_or_default()
    }
    fn priority_selectors(&self) -> HashSet<String> {
        let mut tags = HashSet::new();
        for file in fs::read_dir(&self.vars["PROKOP_SECTION_CACHE_DIR"])
            .into_iter()
            .flatten()
            .flatten()
        {
            if file.path().extension().is_some_and(|ext| ext == "json") {
                for (tag, group) in read_json(file.path())["priorityGroups"]
                    .as_object()
                    .into_iter()
                    .flatten()
                {
                    tags.insert(tag.to_string());
                    let probe = group.s("probe_tag");
                    if !probe.is_empty() {
                        tags.insert(probe);
                    }
                }
            }
        }
        tags
    }
    pub(super) fn capture_selectors(&self) -> Value {
        let state = snapshot(&self.proxies());
        let priority = self.priority_selectors();
        let guarded = read_json(runtime_file(
            "PROKOP_PIN_GUARD_EVENTS_FILE",
            "pin-guard.json",
        ));
        let mut kept = saved();
        let mut changed = false;
        for (group, tag) in state.as_object().into_iter().flatten() {
            if !valid(group)
                || !tag.as_str().is_some_and(valid)
                || priority.contains(group)
                || group.ends_with("-out-probe")
                || guarded[group]["to"] == *tag
                || priority::temporary::owns(group, &text(tag))
                || kept[group] == *tag
            {
                continue;
            }
            remove(&mut kept, group);
            kept[group] = tag.clone();
            changed = true
        }
        if changed {
            save(&mut kept)
        }
        state
    }
    pub(super) fn restore_selectors(&self, snapshot: &Value) {
        for pair in pairs(snapshot, &self.proxies()) {
            clash(
                self.router,
                &[
                    "set_group_proxy",
                    &pair.s("group"),
                    &pair.s("proxy"),
                    "auto",
                ],
            );
        }
    }
    pub(super) fn selector_action(&self, mode: &str, file: &str, payload: &str) -> u8 {
        let data = match mode {
            "selector-state-from-proxies-fixture" => snapshot(&read_json(file)),
            "selector-restore-pairs-fixture" => {
                Value::Array(pairs(&read_json(file), &read_json(payload)))
            }
            "selector-saved-restore-fixture" => {
                self.restore_selectors(&saved());
                return 0;
            }
            "capture-selector-state" => {
                self.capture_selectors();
                return 0;
            }
            _ => self.capture_selectors(),
        };
        println!("{}", json_text(&data));
        0
    }
}
