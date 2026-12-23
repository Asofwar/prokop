//! An unpublished directory never becomes a recovery candidate. Only a
//! checked active generation, or its checked predecessor, may be used.
//! Keep validation streaming even for very large community lists.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
const ALLOWANCE: u64 = 65536;
const MANIFEST: &str = "manifest.json";
const LAST: &str = "last-success.timestamp";
fn format_id() -> String {
    env_or("PROKOP_PERSISTENT_LIST_CACHE_FORMAT", "2")
}
fn temp_root() -> String {
    env_or("TMP_SING_BOX_FOLDER", "/tmp/sing-box")
}
pub(super) fn rulesets() -> PathBuf {
    env_or("TMP_RULESET_FOLDER", &format!("{}/rulesets", temp_root())).into()
}
pub(super) fn runtime_root() -> PathBuf {
    env_or(
        "PROKOP_RUNTIME_LIST_GENERATION_DIR",
        &format!("{}/list-generation", temp_root()),
    )
    .into()
}
fn ram_time() -> String {
    runtime_file(
        "PROKOP_LIST_UPDATE_RUNTIME_STATE_FILE",
        "list-update-last-success.timestamp",
    )
}
fn ram_sig() -> String {
    runtime_file(
        "PROKOP_LIST_UPDATE_RUNTIME_SIGNATURE_FILE",
        "list-update-signature",
    )
}
pub(super) fn last_success() -> u64 {
    let path = env_or(
        "PROKOP_LIST_UPDATE_STATE_FILE",
        &cache::list_root().join(LAST).to_string_lossy(),
    );
    [&path, &ram_time()]
        .into_iter()
        .filter_map(|file| decimal(&head(file)))
        .max()
        .unwrap_or_default()
}
pub(super) fn mark_success(time: u64, sig: &str) {
    for (path, value) in [(ram_time(), time.to_string()), (ram_sig(), sig.to_owned())] {
        let _ = replace(Path::new(&path), format!("{value}\n").as_bytes(), 0o600);
    }
}
pub(super) fn signature(router: &Router) -> Result<String> {
    if let Some(mut cmd) = router.fixture(STATE, &["list-update-signature"]) {
        return capture(&mut cmd)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .ok_or_else(failed);
    }
    state::signature::list_signature(router)
}
fn log_once(key: &str, level: &str, msg: &str) {
    let file = runtime_file(
        "PROKOP_LIST_CACHE_LOG_STATE_FILE",
        "list-cache-restore.log-state",
    );
    if head(&file) != key {
        log(level, msg);
        let _ = replace(Path::new(&file), format!("{key}\n").as_bytes(), 0o600);
    }
}
pub(super) fn capacity(bytes: u64, staged: bool) -> bool {
    let total = cache::allocated(&cache::ruleset_root())
        .unwrap_or_default()
        .saturating_add(bytes);
    let max = number_env("PROKOP_PERSISTENT_LIST_CACHE_MAX_BYTES", cache::RESERVE);
    if total > max {
        log("warn",&format!("Persistent list caches need {total} bytes, exceeding the {max} byte combined limit; keeping the lists in runtime memory only"));
        return false;
    }
    let available =
        decimal(&env_or("PROKOP_PERSISTENT_LIST_CACHE_AVAILABLE_BYTES", "")).or_else(|| {
            let root = cache::list_root();
            ensure_parent(&root).ok()?;
            cache::available(root.parent()?)
        });
    let Some(available) = available else {
        log(
            "warn",
            "Could not determine free flash space; keeping the lists in runtime memory only",
        );
        return false;
    };
    let reserve = number_env(
        "PROKOP_PERSISTENT_LIST_CACHE_MIN_FREE_BYTES",
        cache::RESERVE,
    );
    let left = i128::from(available) - if staged { 0 } else { i128::from(bytes) };
    if left < i128::from(reserve) {
        log("warn",&format!("Persistent list cache would leave only {left} bytes free; at least {reserve} bytes are reserved, keeping the lists in runtime memory only"));
        return false;
    }
    true
}
fn simple(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}
pub(super) fn managed(name: &str) -> bool {
    simple(name)
        && !name.starts_with(['.', '-'])
        && [
            "-lists-ruleset.json",
            "-remote-domains-ruleset.json",
            "-remote-subnets-ruleset.json",
        ]
        .iter()
        .any(|suffix| name.ends_with(suffix))
}
pub(super) fn names(dir: &Path) -> io::Result<Vec<String>> {
    let mut entries = Vec::new();
    if dir.try_exists()? {
        for entry in fs::read_dir(dir)? {
            if let Ok(name) = entry?.file_name().into_string() {
                if managed(&name) {
                    entries.push(name);
                }
            }
        }
    }
    entries.sort_unstable();
    Ok(entries)
}
pub(super) fn valid(path: &Path, format: &str) -> bool {
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0) {
        return false;
    }
    match format {
        "json" => ruleset_cache::shape::read(path).is_some(),
        "srs" => path.to_str().is_some_and(|s| {
            quiet(
                "sing-box",
                &["rule-set", "match", "-f", "binary", s, "prokop.invalid"],
            )
        }),
        _ => true,
    }
}
fn schema(path: &Path, format: &str, checksum: &str) -> bool {
    if format != "srs" {
        return valid(path, format);
    }
    let file = PathBuf::from(runtime_file(
        "PROKOP_LIST_SRS_VALIDATION_DIR",
        "validated-list-srs",
    ))
    .join(checksum);
    if head(&file) == "srs-v1" {
        return true;
    }
    if !valid(path, format) {
        return false;
    }
    let _ = replace(&file, b"srs-v1\n", 0o600);
    true
}
fn digest(path: &Path) -> Option<String> {
    hash_file(path.to_str()?)
}
fn manifest(sig: &str, files: Vec<Value>) -> Value {
    let prefix: String = sig
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(12)
        .collect();
    json!({"format":format_id(),"generation": format!("gen-{}-{}",stamp(), prefix),"signature":sig,"files":files})
}
#[derive(Debug)]
struct Rejection(String, String);
fn reject(key: &str, reason: &str) -> Rejection {
    Rejection(key.to_owned(), reason.to_owned())
}
type Checked = std::result::Result<Generation, Rejection>;
pub(super) struct Generation {
    pub(super) root: PathBuf,
    manifest: Value,
    bytes: u64,
}
impl Generation {
    pub(super) fn files(&self) -> &[Value] {
        self.manifest.items("files")
    }
    fn same(&self, other: &Self) -> bool {
        if self.manifest["signature"] != other.manifest["signature"]
            || self.files().len() != other.files().len()
        {
            return false;
        }
        let by_name: BTreeMap<_, _> = other.files().iter().map(|v| (v.s("name"), v)).collect();
        self.files().iter().all(|v| {
            by_name.get(&v.s("name")).is_some_and(|o| {
                ["kind", "size", "md5", "url", "source_format"]
                    .iter()
                    .all(|&k| v.s(k) == o.s(k))
            })
        })
    }
    fn validate(root: &Path, sig: &str, legacy: bool) -> Checked {
        if !fs::symlink_metadata(root).is_ok_and(|v| v.is_dir())
            || !fs::symlink_metadata(root.join(MANIFEST)).is_ok_and(|v| v.is_file())
        {
            return Err(reject(
                "manifest",
                "generation manifest is missing, invalid, or incompatible",
            ));
        }
        let data = read_json(root.join(MANIFEST));
        let old = legacy && data.s("format") == "1";
        if !old && data.s("format") != format_id() {
            return Err(reject(
                "manifest",
                "generation manifest is missing, invalid, or incompatible",
            ));
        }
        if sig.is_empty() || data.s("signature") != sig {
            return Err(reject(
                "signature",
                "generation signature is stale for the current list configuration",
            ));
        }
        let data = if old {
            let Some(map) = data["files"]
                .as_object()
                .filter(|_| data["sources"].is_array())
            else {
                return Err(reject(
                    "legacy-files",
                    "legacy cache file metadata is invalid",
                ));
            };
            let mut files = Vec::new();
            for (name, sum) in map {
                files.push(json!({"kind":"ruleset","name":name,"md5":sum}));
            }
            for s in data.items("sources") {
                files.push(json!({"kind":"source","name":s["name"],"md5":s["md5"],"url":s["url"],"source_format":s["format"]}));
            }
            manifest(sig, files)
        } else {
            data
        };
        if !data
            .s("generation")
            .strip_prefix("gen-")
            .is_some_and(simple)
        {
            return Err(reject("generation", "generation identity is invalid"));
        }
        if data.items("files").is_empty() {
            return Err(reject("files", "generation file list is invalid"));
        }
        let mut seen = BTreeSet::new();
        let mut files = Vec::new();
        let mut bytes = 0u64;
        for entry in data.items("files") {
            let name = entry.s("name");
            let error = |key: &str, reason: &str| {
                reject(
                    &format!("{key}-{name}"),
                    &format!("{reason} for generation file '{name}'"),
                )
            };
            if !seen.insert(name.clone()) {
                return Err(error("duplicate", "duplicate name"));
            }
            let format = match entry.s("kind").as_str() {
                "ruleset" if managed(&name) => "json".to_owned(),
                "source"
                    if name
                        .strip_prefix("source-")
                        .is_some_and(|s| decimal(s).is_some())
                        && !entry.s("url").is_empty() =>
                {
                    entry.s("source_format")
                }
                _ => return Err(error("invalid-name", "invalid file metadata")),
            };
            let path = root.join(&name);
            let size = fs::symlink_metadata(&path)
                .ok()
                .filter(|v| v.is_file() && v.len() > 0)
                .ok_or_else(|| error("missing", "missing or empty data"))?
                .len();
            if !old && decimal(&entry.s("size")) != Some(size) {
                return Err(error("size", "size verification failed"));
            }
            let checksum = entry.s("md5");
            if digest(&path).as_deref() != Some(checksum.as_str()) {
                return Err(error("md5", "checksum verification failed"));
            }
            if !schema(&path, &format, &checksum) {
                return Err(error("source-schema", "schema validation failed"));
            }
            bytes = bytes.saturating_add(size);
            if old {
                let mut file = entry.clone();
                file["size"] = json!(size);
                files.push(file);
            }
        }
        let manifest = if old { manifest(sig, files) } else { data };
        Ok(Self {
            root: root.to_owned(),
            manifest,
            bytes,
        })
    }
}

fn sibling(dir: &Path, suffix: &str) -> PathBuf {
    let mut name = dir.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}
fn copy(source: &Path, target: &Path) -> io::Result<u64> {
    if !fs::symlink_metadata(source)?.is_file() {
        return Err(io::Error::other("invalid cache source"));
    }
    let mut input = fs::File::open(source)?;
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(target)?;
    let size = io::copy(&mut input, &mut file)?;
    file.flush()?;
    Ok(size)
}
struct Stage(PathBuf);
impl Drop for Stage {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Target {
    Runtime,
    Flash,
    Restore,
    Migrate,
}
impl Target {
    fn root(self) -> PathBuf {
        if self.flash() {
            cache::list_root()
        } else {
            runtime_root()
        }
    }
    fn flash(self) -> bool {
        matches!(self, Self::Flash | Self::Migrate)
    }
    fn fail(self, stage: &str) -> bool {
        let prefix = match self {
            Self::Runtime => "runtime",
            Self::Flash => "persistent",
            _ => return false,
        };
        env_or("PROKOP_LIST_GENERATION_FAIL_PHASE", "") == format!("{prefix}-{stage}")
    }
    fn stage(self) -> Result<Stage> {
        require(!self.fail("stage-create"))?;
        let path = sibling(&self.root(), ".stage");
        require(remove_tree(&path))?;
        cache::private_dir(&path)?;
        Ok(Stage(path))
    }
    fn publish(self, stage: Stage) -> Result<()> {
        let root = self.root();
        let previous = sibling(&root, ".previous");
        require(!self.fail("rename-previous") && remove_tree(&previous))?;
        if root.try_exists()? {
            fs::rename(&root, &previous)?;
        }
        // The failure hook models process death between the two renames.
        // A real rename error restores the old directory immediately.
        require(!self.fail("rename-active"))?;
        if let Err(error) = fs::rename(&stage.0, &root) {
            if previous.exists() {
                let _ = fs::rename(&previous, &root);
            }
            return Err(error.into());
        }
        if !self.fail("cleanup-previous") {
            remove_tree(previous);
        }
        Ok(())
    }
    fn write(self, stage: &Stage, data: &Value, time: Option<u64>) -> Result<Generation> {
        require(!self.fail("manifest-write"))?;
        private_json(stage.0.join(MANIFEST), data)?;
        if let Some(time) = time {
            replace(&stage.0.join(LAST), format!("{time}\n").as_bytes(), 0o600)?;
        }
        require(!self.fail("validate"))?;
        let generation =
            Generation::validate(&stage.0, &data.s("signature"), false).map_err(|_| failed())?;
        if self.flash() && !cache::allocated(&stage.0).is_some_and(|size| capacity(size, true)) {
            log("warn","Completed persistent list cache does not fit the flash safety limits; keeping the lists in runtime memory only");
            return Err(failed());
        }
        Ok(generation)
    }
    fn duplicate(self, src: &Generation, time: Option<u64>) -> Result<Generation> {
        if self.flash() {
            require(capacity(src.bytes.saturating_add(ALLOWANCE), false))?;
        }
        let stage = self.stage()?;
        for file in src.files() {
            require(!self.fail("file-write"))?;
            let name = file.s("name");
            copy(&src.root.join(&name), &stage.0.join(&name))?;
        }
        let mut checked = self.write(&stage, &src.manifest, time)?;
        self.publish(stage)?;
        checked.root = self.root();
        Ok(checked)
    }
}
/// Serialize recovery with writers. In particular a status reader must
/// never decide that another process's in-progress .stage is abandoned.
pub(super) struct Store {
    lock: PathBuf,
    sig: String,
}
impl Drop for Store {
    fn drop(&mut self) {
        lock::release(&self.lock, &my_pid());
    }
}
impl Store {
    pub(super) fn open(sig: String) -> Result<Self> {
        let lock = sibling(&runtime_root(), ".lock");
        ensure_parent(&lock)?;
        require(lock::wait(lock.to_str().ok_or_else(failed)?, &my_pid(), 15))?;
        Ok(Self { lock, sig })
    }
    fn recover(&self, target: Target) -> Checked {
        let root = target.root();
        let previous = sibling(&root, ".previous");
        remove_tree(sibling(&root, ".stage"));
        let mut current = Generation::validate(&root, &self.sig, false);
        if current.is_err() && previous.is_dir() {
            if let Ok(mut old) = Generation::validate(&previous, &self.sig, false) {
                if remove_tree(&root) && fs::rename(&previous, &root).is_ok() {
                    old.root = root.to_owned();
                    current = Ok(old);
                }
            }
        }
        if current.is_ok() {
            remove_tree(previous);
        }
        current
    }
    fn flash(&self) -> Checked {
        let root = cache::list_root();
        let current = self.recover(Target::Flash);
        if current.is_err() && read_json(root.join(MANIFEST)).s("format") == "1" {
            let source = Generation::validate(&root, &self.sig, true)?;
            let time = decimal(&head(root.join(LAST))).unwrap_or_default();
            let migrated = Target::Migrate
                .duplicate(&source, Some(time))
                .map_err(|_| {
                    reject(
                        "legacy-files",
                        "could not migrate the validated legacy cache",
                    )
                })?;
            log_once(&format!("migrated-v1-{}",self.sig),"info","Migrated a validated legacy list cache to generation format 2 without network access");
            return Ok(migrated);
        }
        current
    }
    pub(super) fn flash_valid(&self) -> bool {
        self.flash().is_ok()
    }
    pub(super) fn runtime_active(&self) -> bool {
        self.recover(Target::Runtime).is_ok()
    }
    pub(super) fn invalidate(&self) -> Result<()> {
        require(remove_tree(cache::list_root()))?;
        let dir = rulesets();
        for name in names(&dir)? {
            fs::remove_file(dir.join(name))?;
        }
        Ok(())
    }
    pub(super) fn restore(&self, materialize: bool) -> Result<Generation> {
        if let Ok(active) = self.recover(Target::Runtime) {
            let time = head(ram_time());
            if !materialize
                && !time.is_empty()
                && head(ram_sig()) == self.sig
                && !self.flash().is_ok_and(|disk| active.same(&disk))
            {
                log_once(&format!("ram-{time}-{}",self.sig),"info","Using the newer RAM-only list generation from this boot; the older persistent cache was not restored");
            }
            if materialize {
                active.materialize(|| Ok(()))?;
            }
            return Ok(active);
        }
        let flash = self.flash().map_err(|Rejection(key, reason)| {
            log_once(
                &format!("rejected-{key}"),
                "warn",
                &format!("Persistent list cache was not restored: {reason}"),
            );
            failed()
        })?;
        let active = Target::Restore.duplicate(&flash, None)?;
        if let Err(error) = active.materialize(|| Ok(())) {
            remove_tree(&active.root);
            return Err(error);
        }
        let sources = active
            .files()
            .iter()
            .filter(|e| e["kind"] == "source")
            .count();
        let rules = active.files().len() - sources;
        log_once(&format!("restored-{}-{}",self.sig,active.bytes),"info",&format!("Restored {sources} list sources and {rules} rule-set files from persistent cache ({} bytes); network access was not required",active.bytes));
        Ok(active)
    }
    pub(super) fn commit(&self, rules: &Path, sources: &[Source]) -> Result<(Generation, bool)> {
        let mut paths: Vec<_> = names(rules)?
            .into_iter()
            .map(|name| (rules.join(&name), json!({"name":name,"kind":"ruleset"})))
            .collect();
        for (i, s) in sources.iter().enumerate() {
            paths.push((s.path.clone(),json!({"kind":"source","name":format!("source-{}",i+1),"url":s.url,"source_format":s.format})));
        }
        let total = paths.iter().try_fold(ALLOWANCE, |total, (path, _)| {
            let size = fs::symlink_metadata(path)?.len();
            io::Result::Ok(total.saturating_add(size.div_ceil(4096).saturating_mul(4096)))
        })?;
        let reserve = number_env("PROKOP_LIST_DOWNLOAD_MIN_FREE_BYTES", cache::RESERVE);
        fs::create_dir_all(temp_root())?;
        if cache::available(Path::new(&temp_root()))
            .is_none_or(|v| v < total.saturating_add(reserve))
        {
            log("error","Not enough runtime storage to stage a complete list generation; keeping the active generation");
            return Err(failed());
        }
        let active = self.recover(Target::Runtime);
        let target = Target::Runtime;
        let stage = target.stage()?;
        let mut files = Vec::with_capacity(paths.len());
        for (path, mut entry) in paths {
            require(!target.fail("file-write"))?;
            let file = stage.0.join(entry.s("name"));
            entry["size"] = json!(copy(&path, &file)?);
            entry["md5"] = json!(digest(&file).ok_or_else(failed)?);
            files.push(entry);
        }
        let mut checked = target.write(&stage, &manifest(&self.sig, files), None)?;
        if let Ok(old) = active {
            if env_or("PROKOP_LIST_GENERATION_FAIL_PHASE", "").is_empty() && checked.same(&old) {
                let changed = old.materialize(|| Ok(()))?;
                if !changed {
                    log("info","Validated list generation is unchanged; runtime policy reload is not needed");
                }
                return Ok((old, changed));
            }
        }
        checked.materialize(|| target.publish(stage))?;
        checked.root = target.root();
        Ok((checked, true))
    }
    pub(super) fn persist(&self, runtime: Option<&Generation>, time: u64) -> Result<()> {
        let active;
        let runtime = if let Some(v) = runtime {
            v
        } else {
            active = self.recover(Target::Runtime).map_err(|_| failed())?;
            &active
        };
        if self.recover(Target::Flash).is_ok_and(|v| v.same(runtime)) {
            let file = cache::list_root().join(LAST);
            let value = format!("{time}\n");
            if read(&file) != value && replace(&file, value.as_bytes(), 0o600).is_err() {
                log(
                    "warn",
                    "Persistent list cache is unchanged, but its success time could not be saved",
                );
            }
        } else {
            Target::Flash.duplicate(runtime, Some(time))?;
        }
        Ok(())
    }
}

impl Generation {
    // Verify all replacements first. Keep renamed originals in the
    // same directory until the last replacement has succeeded.
    fn materialize(&self, commit: impl FnOnce() -> Result<()>) -> Result<bool> {
        use std::os::unix::fs::DirBuilderExt;
        let dir = rulesets();
        fs::create_dir_all(&dir)?;
        let work = dir.join(format!(".prokop-restore.{}", stamp()));
        fs::DirBuilder::new().mode(0o700).create(&work)?;
        let work = Stage(work);
        let mut remove: BTreeSet<_> = names(&dir)?.into_iter().collect();
        let mut publish = Vec::new();
        for entry in self.files().iter().filter(|v| v["kind"] == "ruleset") {
            let name = entry.s("name");
            remove.remove(&name);
            let src = self.root.join(&name);
            let file = dir.join(&name);
            if fs::symlink_metadata(&file).is_ok_and(|v| v.is_file())
                && cache::same_bytes(&src, &file)
            {
                continue;
            }
            let tmp = work.0.join(&name);
            copy(&src, &tmp)?;
            require(digest(&tmp).is_some_and(|s| entry["md5"] == s))?;
            publish.push((name, true));
        }
        publish.extend(remove.into_iter().map(|n| (n, false)));
        let changed = publish
            .iter()
            .any(|(n, _)| !n.ends_with("-remote-subnets-ruleset.json"));
        let mut changes = Vec::new();
        let result = (|| -> Result<()> {
            for (name, install) in publish {
                let file = dir.join(&name);
                let old = work.0.join(format!("old-{name}.bak"));
                let saved = match fs::symlink_metadata(&file) {
                    Ok(meta) if meta.is_file() => {
                        fs::rename(&file, &old)?;
                        Some(old)
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                    _ => return Err(io::Error::other("invalid rule-set destination").into()),
                };
                changes.push((file.clone(), saved));
                if install {
                    fs::rename(work.0.join(name), &file)?;
                }
            }
            commit()
        })();
        if result.is_err() {
            for (file, old) in changes.into_iter().rev() {
                if let Some(backup) = old {
                    let _ = fs::rename(backup, file);
                } else {
                    remove_file(file);
                }
            }
        }
        result.map(|_| changed)
    }
}
