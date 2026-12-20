//! Source identity, storage budget and published manifest are shared by
//! startup, scheduled refreshes and manual updates. A failed download
//! must leave a working cache usable, even without free flash space.
pub(super) mod files;
pub(super) mod shape;
mod sources;
use super::*;
pub(super) use sources::Sources;

struct Item {
    key: String,
    url: String,
    format: &'static str,
    interval: String,
    persistent: PathBuf,
    runtime: PathBuf,
}
impl Item {
    fn entry(&self, last: u64) -> Value {
        json!({"url":self.url,"format":self.format,"update_interval":self.interval,"last_success":last})
    }
    fn matches(&self, entry: &Value) -> bool {
        entry["url"] == self.url && entry["format"] == self.format
    }
    fn previous(&self, entry: &Value) -> u64 {
        if self.matches(entry) {
            entry.number("last_success", 0) as u64
        } else {
            0
        }
    }
}
struct Change {
    changed: bool,
    persisted: bool,
}
struct Cache {
    sources: Sources,
    root: PathBuf,
    ram: PathBuf,
    manifest_file: PathBuf,
    runtime_file: PathBuf,
    runtime: Value,
}
fn object(path: &Path) -> Value {
    let v = read_json(path);
    if v.is_object() {
        v
    } else {
        json!({})
    }
}
fn due(interval: &str, last: u64, now: u64) -> bool {
    let seconds = duration(interval)
        .filter(|v| *v >= 1. && v.is_finite() && interval.ends_with(['d', 'h', 'm', 's']))
        .unwrap_or(86400.) as u64;
    last == 0
        || if now < last {
            last - now > seconds
        } else {
            now - last >= seconds
        }
}

impl Cache {
    fn open(sources: Sources) -> Result<Self> {
        let root = cache::ruleset_root();
        let manifest_file = env_or(
            "PROKOP_RULESET_CACHE_MANIFEST",
            &root.join("manifest.json").to_string_lossy(),
        )
        .into();
        let runtime_file = PathBuf::from(env_or(
            "PROKOP_RULESET_RUNTIME_MANIFEST",
            "/var/run/prokop/ruleset-cache-runtime.json",
        ));
        let ram = env_or(
            "PROKOP_RULESET_RUNTIME_CACHE_DIR",
            "/tmp/sing-box/ruleset-cache",
        )
        .into();
        let cache = Self {
            sources,
            root,
            ram,
            manifest_file,
            runtime: object(&runtime_file),
            runtime_file,
        };
        cache.clean()?;
        Ok(cache)
    }
    fn item(&self, entry: &Value) -> Item {
        let url = entry.s("url");
        let key = self.sources.key(&url);
        let (format, ext) = if entry["format"] == "source" {
            ("source", "json")
        } else {
            ("binary", "srs")
        };
        let name = format!("{key}.{ext}");
        let interval = entry.s("update_interval");
        Item {
            key,
            url,
            format,
            interval: if interval.is_empty() {
                "1d".into()
            } else {
                interval
            },
            persistent: self.root.join(&name),
            runtime: self.ram.join(&name),
        }
    }
    fn active<'a>(&self, item: &'a Item) -> Option<(&'a Path, &'static str)> {
        let entry = &self.runtime[&item.key];
        if item.matches(entry) && Path::new(&entry.s("path")) == item.runtime {
            if let Some(kind) = files::validate(&item.runtime, item.format, true) {
                return Some((&item.runtime, kind));
            }
        }
        Some((
            &item.persistent,
            files::validate(&item.persistent, item.format, true)?,
        ))
    }

    fn save(&self, manifest: &Value) -> bool {
        let mut data = json_text(manifest);
        data.push('\n');
        if read(&self.manifest_file) == data {
            return true;
        }
        cache::fits(&self.root, &self.manifest_file, data.len() as u64 + 4095)
            && replace(&self.manifest_file, data.as_bytes(), 0o600).is_ok()
    }
    fn save_runtime(&self) -> io::Result<()> {
        private_json(&self.runtime_file, &self.runtime)
    }
    fn materialize(&mut self, path: &str, allow: bool, running: &str) -> Result<()> {
        let mut config = read_json(path);
        require(config.is_object())?;
        if !config["route"].is_object() {
            config["route"] = json!({});
        }
        let previous = object(&self.manifest_file);
        let mut manifest = json!({});
        for rule in array(&mut config["route"]["rule_set"]) {
            if rule["type"] != "remote" {
                continue;
            }
            let item = self.item(rule);
            let mut last = item
                .previous(&previous[&item.key])
                .max(item.previous(&manifest[&item.key]));
            let mut active = self.active(&item).map(|(p, _)| p);
            if allow && active.is_none() {
                if let Some(change) = self.refresh(&item, "") {
                    active = Some(if change.persisted {
                        last = now().as_secs();
                        &item.persistent
                    } else {
                        &item.runtime
                    });
                }
            }
            let mut format = item.format;
            let local = if let Some(active) = active {
                active.to_owned()
            } else {
                let empty = self.ram.join(format!("empty-{}.json", item.key));
                if shape::read(&empty).is_none() {
                    private_json(&empty, &json!({"version":1,"rules":[]}))?;
                }
                fs::set_permissions(&empty, fs::Permissions::from_mode(0o600))?;
                format = "source";
                eprintln!(
                    "rule-set cache unavailable for tag {}; starting with an empty local rule-set",
                    rule.s("tag")
                );
                empty
            };
            manifest[&item.key] = item.entry(last);
            *rule = json!({"type":"local","tag":rule["tag"],"format":format,"path":local});
        }
        private_json(path, &config)?;
        let saved = self.save(&manifest);
        if let Some(runtime) = self.runtime.as_object_mut() {
            runtime.retain(|key, value| !manifest[key].is_null() && !value.s("path").is_empty());
        }
        if !saved {
            for (key, value) in manifest.as_object().ok_or_else(failed)? {
                if self.runtime[key].is_null() {
                    self.runtime[key] = value.clone();
                }
            }
        }
        self.save_runtime()?;
        self.prune(&manifest, running, saved)
    }
    fn refresh_manifest(&mut self, proxy: &str, due_only: bool) -> Result<u8> {
        let mut manifest = object(&self.manifest_file);
        if let Some(entries) = self.runtime.as_object() {
            for (k, v) in entries {
                if !v.s("url").is_empty() {
                    manifest[k] = v.clone();
                }
            }
        }
        let (mut changed, mut failed_any, mut save) = (false, false, false);
        for entry in manifest.as_object_mut().ok_or_else(failed)?.values_mut() {
            let item = self.item(entry);
            if item.url.is_empty() {
                failed_any = true;
                continue;
            }
            if due_only
                && !due(&item.interval, item.previous(entry), now().as_secs())
                && self.active(&item).is_some()
            {
                continue;
            }
            match self.refresh(&item, proxy) {
                None => failed_any = true,
                Some(result) => {
                    if result.persisted {
                        *entry = item.entry(now().as_secs());
                        save = true;
                    }
                    changed |= result.changed;
                }
            }
        }
        failed_any |= self.save_runtime().is_err();
        if save && !self.save(&manifest) {
            failed_any = true;
        }
        Ok(if changed {
            0
        } else if failed_any {
            2
        } else {
            1
        })
    }
}

pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let sources = Sources(router.data("list-sources", json!({}))?);
    match arg(args,0){
        "fallback-urls"=>for url in sources.fallbacks(arg(args,1)){println!("{url}");},
        "materialize-config"=>Cache::open(sources)?.materialize(arg(args,1),arg(args,2)!="cache-only",arg(args,3))?,
        mode @ ("refresh"|"refresh-if-due"|"refresh-and-reload"|"refresh-if-due-and-reload")=>{
            let due_only=mode.contains("if-due");
            let refresh=||Cache::open(sources)?.refresh_manifest(arg(args,1),due_only);
            if !mode.ends_with("-and-reload"){return refresh();}
            let dir=lifecycle::workers::worker_dir();
            let record=dir.join(my_pid());
            let _=cache::private_dir(&dir);
            let _=process::Identity::record(&record,std::process::id());
            if !stop_requested()&&matches!(refresh(),Ok(0))&&!stop_requested(){
                start_detached(&service_init(),&["reload","ruleset-cache"]);
            }
            remove_file(record);
        }
        _=>return Err(invalid("Usage: singbox/ruleset_cache.uc <materialize-config|refresh|refresh-and-reload|fallback-urls> ..."))
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scheduled_refresh_tolerates_clock_corrections() {
        assert!(due("1d", 0, 0));
        assert!(!due("1h30m", 10, 5409));
        assert!(due("1h30m", 10, 5410));
        assert!(!due("1h", 3610, 10));
        assert!(due("1h", 3611, 10));
        assert!(!due("invalid", 10, 3010));
    }
}
