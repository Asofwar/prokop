use super::*;
use compat::mirrors as paths;
use std::collections::HashSet;
impl Model {
    fn secondary<'a>(&self, url: &'a str) -> Option<&'a str> {
        let known = ["raw", "cdn"]
            .iter()
            .any(|k| url.starts_with(&self.tables.s(k)))
            || self.tables.items("mirrors").iter().any(|m| {
                paths::relative(&text(m), url)
                    .and_then(|s| s.strip_prefix(paths::GEO))
                    .is_some_and(|s| s.starts_with("srs/"))
            });
        if !known {
            return None;
        }
        url.rsplit('/').next()?.strip_suffix(".srs")
    }
    pub(super) fn retired(&mut self) {
        for i in self.ids("section") {
            let mut retained = vec![];
            let mut removed = vec![];
            for item in self.words(i, "rule_set_with_subnets") {
                if let Some(id) = self
                    .secondary(&item)
                    .filter(|key| self.tables["retired"].on(key))
                {
                    let id = id.to_owned();
                    if !removed.contains(&id) {
                        removed.push(id)
                    }
                } else {
                    retained.push(item)
                }
            }
            if removed.is_empty() {
                continue;
            }
            self.keep_list(i, "rule_set_with_subnets", retained);
            let mut markers = self.words(i, "retired_rule_sets");
            for s in &removed {
                if !markers.contains(s) {
                    markers.push(s.clone())
                }
            }
            self.set_list(i, "retired_rule_sets", markers);
            let selected = self.words(i, "community_lists");
            let replacements = removed
                .iter()
                .filter(|key| self.tables["community"].on(key) && !selected.contains(key))
                .collect::<Vec<_>>();
            self.notices.push(json!({"code":"retired_rule_sets","section":self.name(i),"values":removed,"replacements":replacements}))
        }
    }
    pub(super) fn direct(&mut self) {
        let prefix = self.tables.s("raw");
        for i in self.ids("section") {
            let mut items = self.words(i, "rule_set_with_subnets");
            let mut changed = false;
            for url in &mut items {
                if let Some(id) = self
                    .secondary(url)
                    .filter(|key| !url.starts_with(&prefix) && self.tables["current"].on(key))
                {
                    *url = format!("{prefix}{id}.srs");
                    changed = true
                }
            }
            if changed {
                self.set_list(i, "rule_set_with_subnets", items)
            }
        }
    }
    fn direct_url(&self, link: &str) -> Option<String> {
        let tail = self
            .tables
            .items("mirrors")
            .iter()
            .find_map(|m| paths::relative(&text(m), link))?;
        self.tables.items("sources").iter().find_map(|pair| {
            tail.strip_prefix(pair[0].as_str()?)
                .map(|p| format!("{}{p}", text(&pair[1])))
        })
    }
    pub(super) fn mirrors(&mut self) {
        let configured = self.s(0, "mirror_base_url");
        if self
            .tables
            .items("mirrors")
            .iter()
            .any(|m| m == configured.trim_end_matches('/'))
        {
            self.set(0, "mirror_base_url", "")
        }
        let keys = self.tables.list("options");
        for i in self.ids("section") {
            for key in &keys {
                let urls = self.words(i, key);
                let mut seen = HashSet::new();
                let new = urls
                    .iter()
                    .map(|s| self.direct_url(s).unwrap_or_else(|| s.clone()))
                    .filter(|s| seen.insert(s.clone()))
                    .collect::<Vec<_>>();
                if new != urls {
                    self.set_list(i, key, new)
                }
            }
        }
    }
}
