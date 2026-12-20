use super::*;
use regex_lite::Regex;
use std::{collections::HashSet, os::unix::fs::MetadataExt};

fn sidecar(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".validated");
    name.into()
}

pub(in crate::router) fn signature(path: &Path) -> Option<String> {
    let m = fs::symlink_metadata(path).ok()?;
    m.is_file()
        .then(|| format!("{}:{}:{}:{}", m.ino(), m.len(), m.mtime(), m.ctime()))
}
fn mark(path: &Path, kind: &str) {
    let Some(id) = signature(path) else { return };
    let record = format!("{id}\n{kind}\n");
    let file = sidecar(path);
    if read(&file) != record {
        let _ = replace(&file, record.as_bytes(), 0o600);
    }
}
pub(in crate::router) fn recorded(path: &Path, id: &str) -> Option<&'static str> {
    let record = read(sidecar(path));
    let mut lines = record.lines();
    if lines.next()? != id {
        return None;
    }
    match lines.next()? {
        "plain" => Some("plain"),
        "other" => Some("other"),
        _ => None,
    }
}

struct Temporary(PathBuf);
impl Drop for Temporary {
    fn drop(&mut self) {
        remove_file(&self.0);
    }
}
pub(super) fn validate(path: &Path, format: &str, remember: bool) -> Option<&'static str> {
    let id = signature(path)?;
    if format == "source" {
        return shape::read(path);
    }
    if remember {
        if let Some(kind) = recorded(path, &id) {
            return Some(kind);
        }
    }
    let json = Temporary(path.with_file_name(format!(
        ".validate-{}.json",
        hash12(&format!("{}:{}", path.display(), my_pid()))
    )));
    let mut decompile = command("sing-box", &["rule-set", "decompile"]);
    let kind = silent(decompile.arg(path).arg("-o").arg(&json.0))
        .then(|| shape::read(&json.0))
        .flatten()?;
    if signature(path)? != id {
        return None;
    }
    if remember {
        mark(path, kind);
    }
    Some(kind)
}

fn candidate(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".download.{}.{}", now().as_nanos(), my_pid()));
    name.into()
}

fn persist(source: &Path, target: &Path) -> io::Result<()> {
    let tmp = Temporary(candidate(target));
    let mut dest = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp.0)?;
    io::copy(&mut fs::File::open(source)?, &mut dest)?;
    dest.flush()?;
    drop(dest);
    // We have the shape of the validated source already. Ensure the copy
    // is exact instead of decompiling the same list a second time.
    if !cache::same_bytes(source, &tmp.0) {
        return Err(io::Error::other("incomplete rule-set copy"));
    }
    fs::rename(&tmp.0, target)
}

impl Cache {
    fn fetch(&self, url: &str, path: &Path, proxy: &str) -> bool {
        let download = |resolve: Option<&str>| {
            let Some(mut cmd) = cache::limited_curl(path) else {
                return 1;
            };
            cmd.args([
                "--fail",
                "--location",
                "--silent",
                "--show-error",
                "--connect-timeout",
                "8",
                "--max-time",
                "30",
                "--globoff",
            ]);
            if !proxy.is_empty() {
                cmd.args(["--proxy", &format!("http://{proxy}"), "--noproxy", ""]);
            }
            if let Some(value) = resolve {
                cmd.args(["--resolve", value]);
            }
            execute(
                cmd.arg("--output")
                    .arg(path)
                    .args(["--", url])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null()),
            )
        };
        match download(None) {
            0 => true,
            6 if proxy.is_empty() => {
                let Some(value) = cache::resolve(
                    url,
                    &self.sources.0.s("bootstrap"),
                    cache::AnswerOrder::PreferV4,
                ) else {
                    return false;
                };
                eprintln!(
                    "rule-set download retrying with Bootstrap DNS for {}",
                    generator::dns::host(url)
                );
                download(Some(&value)) == 0
            }
            _ => false,
        }
    }

    pub(super) fn refresh(&mut self, item: &Item, proxy: &str) -> Option<Change> {
        let current = self.active(item);
        for url in self.sources.candidates(&item.url) {
            let tmp = Temporary(candidate(&item.runtime));
            if !self.fetch(&url, &tmp.0, proxy) {
                continue;
            }
            fs::set_permissions(&tmp.0, fs::Permissions::from_mode(0o600)).ok()?;
            let existing = current
                .as_ref()
                .filter(|(p, _)| cache::same_bytes(p, &tmp.0));
            let changed = existing.is_none();
            if existing.is_some_and(|(path, _)| path == &item.persistent) {
                return Some(Change {
                    changed,
                    persisted: true,
                });
            }
            let kind = match existing {
                Some((_, kind)) => *kind,
                None => match validate(&tmp.0, item.format, false) {
                    Some(kind) => kind,
                    None => continue,
                },
            };
            let persisted = cache::fits_file(&self.root, &item.persistent, &tmp.0)
                && persist(&tmp.0, &item.persistent).is_ok();
            if persisted {
                if item.format == "binary" {
                    mark(&item.persistent, kind);
                }
                if item.runtime != item.persistent {
                    remove_file(&item.runtime);
                    remove_file(sidecar(&item.runtime));
                }
                remove(&mut self.runtime, &item.key);
            } else {
                if changed {
                    fs::rename(&tmp.0, &item.runtime).ok()?;
                    if item.format == "binary" {
                        mark(&item.runtime, kind);
                    }
                }
                let mut runtime = item.entry(now().as_secs());
                runtime["path"] = json!(item.runtime);
                self.runtime[&item.key] = runtime;
            }
            return Some(Change { changed, persisted });
        }
        None
    }

    pub(super) fn clean(&self) -> Result<()> {
        let temporary=Regex::new(r"^([0-9a-f]{12}\.(srs|json)\.download\.[0-9]+\.[0-9]+(\.validated)?|manifest\.json\.[0-9]+\.[0-9]+\.tmp|\.validate-[0-9a-f]{12}\.json)$").map_err(|_|failed())?;
        let max_age = number_env("PROKOP_RULESET_CACHE_TEMP_MAX_AGE", 3600);
        let now = now().as_secs() as i64;
        for dir in [&self.root, &self.ram] {
            cache::private_dir(dir)?;
            for file in fs::read_dir(dir)?.flatten() {
                if temporary.is_match(&file.file_name().to_string_lossy()) {
                    let t = file.metadata().map_or(0, |m| m.mtime());
                    if t <= 0 || t > now || now.abs_diff(t) >= max_age {
                        remove_file(file.path());
                    }
                }
            }
        }
        Ok(())
    }
    pub(super) fn prune(&self, manifest: &Value, running: &str, saved: bool) -> Result<()> {
        let mut keep = HashSet::<PathBuf>::new();
        for rule in read_json(running)["route"].items("rule_set") {
            if rule["type"] == "local" {
                keep.insert(rule.s("path").into());
            }
        }
        if let Some(entries) = manifest.as_object() {
            for (key, entry) in entries {
                keep.insert(self.item(entry).persistent);
                for dir in [&self.root, &self.ram] {
                    keep.insert(dir.join(format!("empty-{key}.json")));
                }
            }
        }
        if let Some(entries) = self.runtime.as_object() {
            for entry in entries.values() {
                keep.insert(entry.s("path").into());
            }
        }
        let managed =
            Regex::new(r"^([0-9a-f]{12}\.(srs|json)(\.validated)?|empty-[0-9a-f]{12}\.json)$")
                .map_err(|_| failed())?;
        for dir in [&self.ram, &self.root] {
            if !saved && dir == &self.root {
                continue;
            }
            for file in fs::read_dir(dir)?.flatten() {
                let name = file.file_name();
                let name = name.to_string_lossy();
                let path = dir.join(name.strip_suffix(".validated").unwrap_or(&name));
                if managed.is_match(&name) && !keep.contains(&path) {
                    remove_file(file.path());
                }
            }
        }
        Ok(())
    }
}
