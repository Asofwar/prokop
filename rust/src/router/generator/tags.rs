use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Tags {
    taken: HashSet<String>,
    next: HashMap<String, u32>,
}

impl Tags {
    pub(super) fn reserved(names: &[&str]) -> Self {
        Self {
            taken: names.iter().copied().map(str::to_owned).collect(),
            ..Self::default()
        }
    }

    pub(super) fn reserve(&mut self, name: String) {
        self.taken.insert(name);
    }

    // A cursor per base avoids rescanning earlier suffixes across large subscriptions.
    pub(super) fn unique(&mut self, base: &str) -> String {
        let base = if base.is_empty() { "server" } else { base };
        if self.taken.insert(base.into()) {
            return base.into();
        }
        let n = self.next.entry(base.to_owned()).or_insert(1);
        while *n < 100000 {
            let candidate = format!("{base}-{n}");
            *n += 1;
            if self.taken.insert(candidate.clone()) {
                return candidate;
            }
        }
        format!("{base}-overflow")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_unused_suffix_including_other_bases_and_reserved_tags() {
        let mut tags = Tags::reserved(&["x-1", "x-3"]);
        let mut taken = tags.taken.clone();
        for name in ["x", "x", "y", "x-1", "x", "", "", "y", "x", "x-2", "x"]
            .into_iter()
            .map(String::from)
            .chain((0..300).map(|i| {
                if i % 3 == 0 {
                    format!("node-{}", i % 7)
                } else {
                    "node".into()
                }
            }))
        {
            let base = if name.is_empty() {
                "server"
            } else {
                name.as_str()
            };
            let expected = std::iter::once(base.to_owned())
                .chain((1..).map(|i| format!("{base}-{i}")))
                .find(|n| taken.insert(n.clone()))
                .unwrap();
            assert_eq!(tags.unique(&name), expected);
        }
    }

    #[test]
    fn duplicate_names_advance_the_cursor() {
        let mut tags = Tags::default();
        assert_eq!(tags.unique("Same name"), "Same name");
        for i in 1..5000 {
            assert_eq!(tags.unique("Same name"), format!("Same name-{i}"));
        }
        assert_eq!(tags.next["Same name"], 5000);
    }
}
