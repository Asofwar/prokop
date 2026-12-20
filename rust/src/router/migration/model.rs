//! Keep row indices stable across type changes and renames. Every edit
//! updates the in-memory candidate and records the corresponding UCI edit.
use super::*;
use std::collections::{HashMap, HashSet};

const KNOWN: [&str; 7] = [
    "settings",
    "rule",
    "section",
    "subscription_url",
    "section_interface",
    "urltest",
    "urltest_override",
];

pub(super) fn list(row: &Value, key: &str) -> Vec<String> {
    match &row[key] {
        Value::Array(_) => strings(&row[key]),
        Value::Null => vec![],
        v if text(v).is_empty() => vec![],
        v => vec![text(v)],
    }
}
pub(in crate::router) struct Model {
    pub rows: Vec<Value>,
    pub tables: Value,
    pub ops: Vec<Value>,
    pub notices: Vec<Value>,
    pub removed: Vec<String>,
    pub created: HashSet<String>,
    pub podkop: bool,
    groups: HashMap<String, Vec<usize>>,
    added: HashSet<(usize, String, String)>,
    order: Vec<usize>,
    child_index: usize,
}
impl Model {
    fn new(router: &Router, settings: Value) -> Result<Self> {
        let tables = router.data("migration-tables", json!({}))?;
        require(tables["defaults"].is_object())?;
        Ok(Self {
            rows: vec![settings],
            tables,
            ops: vec![],
            notices: vec![],
            removed: vec![],
            created: HashSet::new(),
            podkop: false,
            groups: HashMap::new(),
            added: HashSet::new(),
            order: vec![],
            child_index: 0,
        })
    }
    fn push(&mut self, kind: &str, row: Value) -> usize {
        let i = self.rows.len();
        self.rows.push(row);
        self.order.push(i);
        self.groups.entry(kind.into()).or_default().push(i);
        i
    }
    pub fn with_rows(router: &Router, rows: Vec<Value>, restore: bool) -> Result<Self> {
        let mut model = Self::new(router, json!({}))?;
        for row in rows {
            if !row.is_object() {
                continue;
            }
            let kind = row.s(".type");
            if row[".name"] == "settings" && model.rows[0].get(".name").is_none() {
                model.rows[0] = row;
                model.order.push(0)
            } else {
                model.push(
                    if KNOWN[1..].contains(&kind.as_str()) {
                        &kind
                    } else {
                        "other"
                    },
                    row,
                );
            }
        }
        if restore {
            require(model.rows[0][".name"] == "settings")?
        }
        Ok(model)
    }
    pub fn fixture(router: &Router, data: Value) -> Result<Self> {
        let mut settings = if data["settings"].is_object() {
            data["settings"].clone()
        } else {
            json!({})
        };
        for k in [".name", ".type"] {
            if settings[k].is_null() {
                settings[k] = "settings".into()
            }
        }
        let mut model = Self::new(router, settings)?;
        model.order.push(0);
        for kind in &KNOWN[1..] {
            let rows = &data[*kind];
            if rows.is_object() {
                model.push(kind, rows.clone());
                continue;
            }
            let entries = if rows.is_array() {
                values(rows)
            } else {
                data.items(&format!("{kind}s"))
            };
            for row in entries {
                model.push(
                    kind,
                    if row.is_object() {
                        row.clone()
                    } else {
                        json!({})
                    },
                );
            }
        }
        if let Value::Object(entries) = data {
            for (kind, group) in entries {
                if KNOWN.contains(&kind.as_str())
                    || kind.strip_suffix('s').is_some_and(|s| KNOWN.contains(&s))
                {
                    continue;
                }
                let rows = if let Value::Array(a) = group {
                    a
                } else {
                    vec![group]
                };
                for mut row in rows {
                    if row[".name"].is_null() {
                        continue;
                    }
                    if row[".type"].is_null() {
                        row[".type"] = kind.clone().into()
                    }
                    model.push("other", row);
                }
            }
        }
        Ok(model)
    }
    pub fn ids(&self, kind: &str) -> Vec<usize> {
        self.groups.get(kind).cloned().unwrap_or_default()
    }
    pub fn all(&self) -> Vec<usize> {
        let mut out = vec![0];
        for key in KNOWN[1..].iter().chain(["other"].iter()) {
            out.extend(self.ids(key))
        }
        out
    }
    pub fn ordered(mut self) -> Vec<Value> {
        self.order.iter().map(|&i| self.rows[i].take()).collect()
    }
    pub fn convert_rules(&mut self) {
        let rules = self.groups.remove("rule").unwrap_or_default();
        self.groups
            .entry("section".into())
            .or_default()
            .extend(rules)
    }
    pub fn export(&self) -> Value {
        let mut data = json!({"settings":self.rows[0],"section":[]});
        for kind in [
            "section",
            "rule",
            "subscription_url",
            "section_interface",
            "urltest",
            "urltest_override",
            "other",
        ] {
            for i in self.ids(kind) {
                let key = if kind == "other" {
                    self.rows[i].s(".type")
                } else {
                    kind.into()
                };
                array(&mut data[key]).push(self.rows[i].clone())
            }
        }
        data
    }
    pub fn name(&self, i: usize) -> String {
        self.rows[i].s(".name")
    }
    pub fn has(&self, i: usize, key: &str) -> bool {
        !self.rows[i][key].is_null()
    }
    pub fn s(&self, i: usize, key: &str) -> String {
        self.rows[i].s(key)
    }
    pub fn list(&self, i: usize, key: &str) -> Vec<String> {
        list(&self.rows[i], key)
    }
    pub fn words(&self, i: usize, key: &str) -> Vec<String> {
        self.rows[i].list(key)
    }
    pub fn set(&mut self, i: usize, key: &str, value: impl Into<String>) {
        let v = value.into();
        if self.has(i, key) && self.s(i, key) == v {
            return;
        }
        self.ops
            .push(json!({"op":"set","section":self.name(i),"option":key,"value":v}));
        self.rows[i][key] = v.into();
    }
    pub fn default(&mut self, i: usize, key: &str, v: impl Into<String>) {
        if !self.has(i, key) {
            self.set(i, key, v)
        }
    }
    pub fn del(&mut self, i: usize, key: &str) {
        if !self.has(i, key) {
            return;
        }
        self.ops
            .push(json!({"op":"delete","section":self.name(i),"option":key}));
        remove(&mut self.rows[i], key)
    }
    pub fn set_list(&mut self, i: usize, key: &str, mut items: Vec<String>) {
        items.retain(|s| !s.is_empty());
        if self.has(i, key) && self.list(i, key) == items {
            return;
        }
        self.ops
            .push(json!({"op":"set_list","section":self.name(i),"option":key,"values":items}));
        self.rows[i][key] = json!(items)
    }
    pub fn keep_list(&mut self, i: usize, key: &str, items: Vec<String>) {
        if items.is_empty() {
            self.del(i, key)
        } else {
            self.set_list(i, key, items)
        }
    }
    pub fn add(&mut self, i: usize, key: &str, value: &str) {
        if value.is_empty() || !self.added.insert((i, key.into(), value.into())) {
            return;
        }
        let section = self.name(i);
        if let Some(op) = self
            .ops
            .last_mut()
            .filter(|op| op["op"] == "add_list" && op["section"] == section && op["option"] == key)
        {
            if !op.items("values").iter().any(|v| v == value) {
                array(&mut op["values"]).push(value.into());
                array(&mut self.rows[i][key]).push(value.into());
                op["count"] = (op.number("count", 1) + 1).into()
            }
            return;
        }
        let mut vals = self.words(i, key);
        if vals.iter().any(|s| s == value) {
            return;
        }
        vals.push(value.into());
        self.ops
            .push(json!({"op":"add_list","section":section,"option":key,"values":vals}));
        self.rows[i][key] = json!(vals);
    }
    // The fixture protocol records one operation per addition, all with
    // the final array. A live cursor only needs to set this list once.
    pub fn trace(&self) -> Vec<Value> {
        self.ops
            .iter()
            .flat_map(|op| {
                let mut row = op.clone();
                remove(&mut row, "count");
                std::iter::repeat_n(row, op.number("count", 1) as usize)
            })
            .collect()
    }
    pub fn child(&mut self, parent: usize, kind: &str) -> usize {
        self.child_index += 1;
        let name = format!("__{kind}_{}", self.child_index);
        let id = self.push(kind, json!({".name":name,".type":kind}));
        self.ops
            .push(json!({"op":"create","section":name,"type":kind,"anonymous":true}));
        self.created.insert(name);
        self.set(id, "section", self.name(parent));
        id
    }
    pub fn rename(&mut self, i: usize, new: String) {
        self.ops
            .push(json!({"op":"rename","section":self.name(i),"name":new}));
        self.rows[i][".name"] = new.into();
        if self.has(i, ".anonymous") {
            self.rows[i][".anonymous"] = false.into()
        }
    }
    pub fn kind(&mut self, i: usize, name: &str) {
        if self.rows[i][".type"] == name {
            return;
        }
        self.rows[i][".type"] = name.into();
        self.ops
            .push(json!({"op":"set_type","section":self.name(i),"type":name}))
    }
}
