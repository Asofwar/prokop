use super::*;
use schema::metadata as records;
pub(super) use schema::metadata::{attach, extra};
fn object(v: Value) -> Value {
    if v.is_object() {
        v
    } else {
        json!({})
    }
}
fn safe_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|v| v.is_ascii_alphanumeric() || b"_-".contains(&v))
}
pub(super) fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}
pub(super) fn stats(feed: &Value) -> String {
    stat_text(
        feed.items("outbounds").len(),
        feed.number("skipped", 0) as usize,
        feed.number("placeholders", 0) as usize,
    )
}
pub(super) fn stat_text(added: usize, skipped: usize, hidden: usize) -> String {
    let mut msg = count(added, "proxy entry", "proxy entries");
    if skipped > 0 {
        msg += &format!(", {}", count(skipped, "skipped entry", "skipped entries"));
    }
    if hidden > 0 {
        msg+=&format!(", {} with address 0.0.0.0 or :: skipped (the provider's notices, such as an expired subscription)",count(hidden,"placeholder entry","placeholder entries"));
    }
    msg
}
pub(super) fn summary(name: &str, index: &str, stats: &str, state: &str) -> String {
    let prefix = format!("Subscription source {index} for rule '{name}'");
    match state {
        "unchanged" => format!("{prefix} is unchanged: {stats}"),
        "runtime-unchanged" => {
            format!("{prefix} refreshed: runtime proxy entries are unchanged ({stats})")
        }
        _ => format!("{prefix} imported: {stats}"),
    }
}
pub(super) struct Metadata {
    path: PathBuf,
    version: u64,
    name: String,
    data: Value,
}
impl Metadata {
    pub fn load(dir: &Path, version: &str, name: &str) -> Self {
        let path = dir.join(format!("{name}.json"));
        let data = if safe_name(name) {
            object(read_json(&path))
        } else {
            json!({})
        };
        Self {
            path,
            version: decimal(version).unwrap_or(0),
            name: name.into(),
            data,
        }
    }
    fn save(&mut self) -> Result<()> {
        require(safe_name(&self.name))?;
        let v = &mut self.data;
        v["version"] = self.version.into();
        v["section"] = self.name.clone().into();
        for key in [
            "links",
            "outboundMetadata",
            "servers",
            "urltestGroups",
            "priorityGroups",
        ] {
            if !v[key].is_object() {
                v[key] = json!({});
            }
        }
        for key in ["names", "countries"] {
            if !v["outboundMetadata"][key].is_object() {
                v["outboundMetadata"][key] = json!({});
            }
        }
        array(&mut v["urltestCandidateTags"]);
        array(&mut v["subscriptionMetadata"]);
        private_json(&self.path, v)?;
        Ok(())
    }
    pub fn set(&mut self, items: Vec<Value>) -> Result<()> {
        self.data["subscriptionMetadata"] = Value::Array(items);
        self.save()
    }
    pub fn project(&self, legacy: &Path, outbound: bool) -> Value {
        if outbound {
            return self.outbound(legacy);
        }
        let items = self.items(legacy);
        if items.is_empty() {
            json!({})
        } else {
            Value::Array(items)
        }
    }
    fn items(&self, legacy: &Path) -> Vec<Value> {
        if !safe_name(&self.name) {
            return vec![];
        }
        let items = &self.data["subscriptionMetadata"];
        if items.is_array() {
            records::items(items.clone())
        } else {
            records::items(read_json(legacy))
        }
    }
    pub fn get(&self, legacy: &Path, index: usize, id: &str) -> Option<Value> {
        let mut items = self.items(legacy);
        records::select(&mut items, index, id, true);
        attach(items.into_iter().next()?, index, id)
    }
    pub fn update(&mut self, legacy: &Path, index: usize, id: &str, metadata: Value) -> Result<()> {
        let mut items = self.items(legacy);
        records::select(&mut items, index, id, false);
        items.extend(attach(metadata, index, id));
        items.sort_by_key(records::order);
        self.set(items)
    }
    fn outbound(&self, legacy: &Path) -> Value {
        let mut result = json!({"names":{},"countries":{}});
        if !safe_name(&self.name) {
            return result;
        }
        let old;
        let mut data = &self.data["outboundMetadata"];
        if !data.is_object() {
            old = read_json(legacy);
            data = &old;
        }
        let tags = self.data.items("urltestCandidateTags");
        for key in ["names", "countries"] {
            if !tags.is_empty() {
                for tag in tags.iter().map(text).filter(|s| !s.is_empty()) {
                    let value = &data[key][&tag];
                    if !value.is_null() {
                        result[key][&tag] = value.clone();
                    }
                }
            } else if let Some(values) = data[key].as_object() {
                for (tag, value) in values {
                    if ["urltestGroups", "priorityGroups"]
                        .iter()
                        .all(|key| self.data[key][tag].is_null() || self.data[key][tag] == false)
                    {
                        result[key][tag] = value.clone();
                    }
                }
            }
        }
        result
    }
}

pub(super) fn action(mode: &str, args: &[&str]) -> Result<u8> {
    let a = |i| arg(args, i);
    let path = |i| Path::new(a(i));
    let index = |i| a(i).parse::<usize>().unwrap_or_default();
    let show = |v: &Value| println!("{}", json_text(v));
    match mode {
        "json-length" => {
            let v = read_json(a(0));
            println!(
                "{}",
                v.as_object().map_or_else(|| values(&v).len(), |o| o.len())
            );
        }
        "object-has-extra-keys" => return Ok(as_status(extra(&read_json(a(0))))),
        "subscription-import-stats" => println!("{}", stats(&read_json(a(0)))),
        "subscription-source-summary" => {
            println!("{}", summary(a(0), a(1), &stats(&read_json(a(2))), a(3)))
        }
        "empty-outbound-metadata" => show(&json!({"names":{},"countries":{}})),
        "get-outbound-metadata" | "get-subscription-metadata" => show(
            &Metadata::load(path(0), "", a(1)).project(path(2), mode == "get-outbound-metadata"),
        ),
        "append-metadata-file" | "append-cached-metadata" => {
            if a(0).is_empty() {
                return Ok(0);
            }
            let item = if mode == "append-metadata-file" {
                attach(read_json(a(1)), index(2), a(3))
            } else {
                Metadata::load(path(1), "", a(2)).get(path(3), index(4), a(5))
            };
            if let Some(item) = item {
                let mut v = read_json(a(0));
                array(&mut v).push(item);
                private_json(a(0), &v)?;
            }
        }
        _ => {
            let mut meta = Metadata::load(path(0), a(1), a(2));
            match mode {
                "write-outbound-metadata" => {
                    meta.data["outboundMetadata"] = json!({"names":object(read_json(a(3))),"countries":object(read_json(a(4)))});
                    meta.data["servers"] = object(read_json(a(5)));
                    meta.save()?;
                }
                "write-subscription-metadata" => meta.set(records::items(read_json(a(3))))?,
                "write-source-metadata" => meta.update(path(6), index(3), a(4), read_json(a(5)))?,
                _ => return Err(failed()),
            }
        }
    }
    Ok(0)
}
