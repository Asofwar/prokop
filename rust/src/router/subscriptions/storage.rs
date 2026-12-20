use super::*;
use std::collections::HashSet;

pub(super) fn safe(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && !name.contains("..")
        && !name.contains(['/', '\0', '\n', '\r'])
}
pub(super) fn source_id(section: &str, index: usize) -> String {
    format!("{section}-subscription-{index}")
}
pub(super) fn nonempty(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|s| s.is_file() && s.len() > 0)
}
pub(super) fn file(dir: &Path, name: &str, suffix: &str) -> PathBuf {
    dir.join(format!("{name}.{suffix}"))
}

pub(super) struct Paths {
    pub tmp: PathBuf,
    pub flash: PathBuf,
    pub sections: PathBuf,
    pub links: PathBuf,
    pub metadata: PathBuf,
    pub outbound: PathBuf,
    pub updates: PathBuf,
    pub format: String,
    sing: PathBuf,
    sets: PathBuf,
}
impl Paths {
    pub fn new() -> Self {
        let sing = env_or("TMP_SING_BOX_FOLDER", "/tmp/sing-box");
        Self {
            tmp: env_or("TMP_SUBSCRIPTION_FOLDER", &format!("{sing}/subscriptions")).into(),
            flash: env_or(
                "PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_DIR",
                "/etc/prokop/subscription-cache",
            )
            .into(),
            sections: runtime_file("PROKOP_SECTION_CACHE_DIR", "section-cache").into(),
            links: runtime_file("PROKOP_SUBSCRIPTION_LINKS_DIR", "subscription-links").into(),
            metadata: runtime_file("PROKOP_SUBSCRIPTION_METADATA_DIR", "subscription-metadata")
                .into(),
            outbound: runtime_file("PROKOP_OUTBOUND_METADATA_DIR", "outbound-metadata").into(),
            updates: runtime_file(
                "PROKOP_SUBSCRIPTION_UPDATE_STATE_DIR",
                "subscription-update",
            )
            .into(),
            format: env_or("PROKOP_RUNTIME_CACHE_FORMAT", "11"),
            sets: env_or("TMP_RULESET_FOLDER", &format!("{sing}/rulesets")).into(),
            sing: sing.into(),
        }
    }
    pub fn ensure(&self) -> Result<()> {
        fs::create_dir_all(&self.sing)?;
        fs::create_dir_all(&self.sets)?;
        fs::create_dir_all(state_dir())?;
        for dir in [
            &self.tmp,
            &self.updates,
            &self.sections,
            &self.metadata,
            &self.outbound,
        ] {
            cache::private_dir(dir)?;
        }
        Ok(())
    }
    pub fn clear(&self) -> Result<()> {
        for dir in [
            &self.tmp,
            &self.links,
            &self.metadata,
            &self.outbound,
            &self.sections,
        ] {
            require(remove_tree(dir))?;
        }
        Ok(())
    }
    pub fn ensure_format(&self) -> Result<()> {
        self.migrate_format(true)
    }
    pub fn migrate_format(&self, clear_runtime: bool) -> Result<()> {
        fs::create_dir_all(state_dir())?;
        let current = runtime_file("PROKOP_RUNTIME_CACHE_FORMAT_FILE", "cache-format");
        let marker = env_or(
            "PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_FORMAT_FILE",
            &self.flash.join("cache-format").to_string_lossy(),
        );
        let format = env_or("PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_FORMAT", "10");
        let valid = head(&marker) == format;
        if clear_runtime && head(&current) != self.format {
            log(
                "info",
                "Runtime subscription cache format changed; clearing old subscription cache",
            );
            if valid {
                for item in fs::read_dir(&self.flash).into_iter().flatten().flatten() {
                    if item.path().extension().is_some_and(|s| s == "json") {
                        if let Ok(mut reply) = crate::links::share::populate(read_json(item.path()))
                        {
                            if reply["feed"].is_object() {
                                private_json(item.path(), &reply["feed"].take())?;
                            }
                        }
                    }
                }
            }
            self.clear()?;
            self.ensure()?;
            replace(
                Path::new(&current),
                format!("{}\n", self.format).as_bytes(),
                0o600,
            )?;
        }
        if !valid {
            require(remove_tree(&self.flash))?;
            cache::private_dir(&self.flash)?;
            replace(Path::new(&marker), format!("{format}\n").as_bytes(), 0o600)?;
        }
        Ok(())
    }
    pub fn meta(&self, name: &str) -> Metadata {
        Metadata::load(&self.sections, &self.format, name)
    }
    pub fn legacy_meta(&self, name: &str) -> PathBuf {
        file(&self.metadata, name, "json")
    }
    pub fn flash_meta(&self, id: &str) -> PathBuf {
        file(&self.flash, id, "metadata.json")
    }
    pub fn cached_metadata(&self, section: &str, index: usize, id: &str) -> Option<Value> {
        metadata::attach(read_json(self.flash_meta(id)), index, id).or_else(|| {
            self.meta(section)
                .get(&self.legacy_meta(section), index, id)
        })
    }
    pub fn prune(&self, sections: &[Value]) {
        let dirs = [
            self.tmp.as_path(),
            &self.flash,
            &self.sections,
            &self.links,
            &self.metadata,
            &self.outbound,
        ];
        let keep = Keep::new(sections);
        for dir in dirs {
            for file in fs::read_dir(dir).into_iter().flatten().flatten() {
                if file.file_type().is_ok_and(|v| v.is_file()) && keep.stale(&dirs, &file.path()) {
                    remove_file(file.path());
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Keep {
    groups: [Vec<String>; 3],
    names: [HashSet<String>; 3],
}
impl Keep {
    pub fn new(sections: &[Value]) -> Self {
        let mut keep = Self::default();
        for section in sections {
            let name = section.s(".name");
            if !safe(&name) {
                continue;
            }
            keep.add(0, name.clone());
            for index in 1..=sources(section).len() {
                keep.add(1, source_id(&name, index));
            }
        }
        keep
    }
    fn add(&mut self, group: usize, name: String) {
        for group in [group, 2] {
            if self.names[group].insert(name.clone()) {
                self.groups[group].push(name.clone());
            }
        }
    }
    pub fn missing(sections: &[Value], path: &Path) -> bool {
        sections.iter().filter(|s| subscription(s)).any(|s| {
            let name = s.s(".name");
            safe(&name) && !exists(file(path, &name, "json"))
        })
    }
    pub fn print(&self, sections: &[Value], path: &Path) {
        for (group, key) in self.groups.iter().zip(["sections", "sources", "all"]) {
            println!("{key}\t{}", group.join(" "));
        }
        println!("missing\t{}", bit(Self::missing(sections, path)));
    }
    pub fn stale(&self, dirs: &[&Path], path: &Path) -> bool {
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            return false;
        };
        let Some(key) = [
            ".metadata.json",
            ".json",
            ".url",
            ".user_agent",
            ".hwid",
            ".headers",
        ]
        .iter()
        .find_map(|s| name.strip_suffix(s))
        .filter(|s| !s.is_empty()) else {
            return false;
        };
        let Some(i) = dirs
            .iter()
            .position(|d| !d.as_os_str().is_empty() && path.starts_with(d))
        else {
            return true;
        };
        !self.names[match i {
            0 | 1 => 1,
            2 => 2,
            _ => 0,
        }]
        .contains(key)
    }
}

#[derive(Default, PartialEq, Eq, Clone)]
pub(super) struct Identity {
    pub url: String,
    pub agent: String,
    pub hwid: String,
    pub hash: String,
}
impl Identity {
    pub fn new(url: &str, agent: &str, hwid: &str, hash: &str) -> Self {
        Self {
            url: url.into(),
            agent: agent.into(),
            hwid: hwid.into(),
            hash: hash.into(),
        }
    }
    pub fn load(dir: &Path, id: &str) -> Self {
        let value = |key| read(file(dir, id, key));
        Self {
            url: value("url"),
            agent: value("user_agent"),
            hwid: value("hwid"),
            hash: value("headers"),
        }
    }
    pub fn equivalent(&self, actual: &Self, client: &download::Client, default: &str) -> bool {
        self.url == actual.url
            && client.matches(&self.agent, &actual.agent, default)
            && (self.hwid == actual.hwid || self.hwid.is_empty() && actual.hwid == client.hwid())
            && self.hash == actual.hash
    }
}

pub(super) struct Profile {
    pub name: String,
    pub index: usize,
    pub id: String,
    pub expected: Identity,
    pub headers: Vec<String>,
    pub through: String,
}

pub(super) fn digest(program: &str, data: &str, len: usize) -> Result<String> {
    let mut child = Command::new(program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let sent = child
        .stdin
        .take()
        .ok_or_else(failed)?
        .write_all(data.as_bytes());
    let result = child.wait_with_output()?;
    sent?;
    let hash = String::from_utf8_lossy(&result.stdout);
    let hash = hash.split_whitespace().next().ok_or_else(failed)?;
    require(
        result.status.success() && hash.len() == len && hash.bytes().all(|v| v.is_ascii_hexdigit()),
    )?;
    Ok(hash.into())
}
impl Profile {
    pub fn parse(name: &str, index: usize, source: &Value) -> Result<Self> {
        require(safe(name))?;
        let entry = crate::subscription::metadata::source(&source.s("id"));
        let parsed = &entry["entry"];
        if !parsed.on("valid") {
            return Err(Failure(1, parsed.s("error")));
        }
        let headers = strings(&source["headers"]);
        let hash = if headers.is_empty() {
            String::new()
        } else {
            let data = format!("{}\n", headers.join("\n"));
            format!("sha256:{}", digest("sha256sum", &data, 64)?)
        };
        let expected = Identity {
            url: parsed.s("url"),
            agent: source.s("user_agent"),
            hwid: source.s("hwid"),
            hash,
        };
        Ok(Self {
            name: name.into(),
            index,
            id: source_id(name, index),
            expected,
            headers,
            through: source.s("download_section"),
        })
    }
    pub fn still_current(&self, router: &Router) -> bool {
        let Ok(snapshot) = read_config(router, "") else {
            return false;
        };
        let Some(section) = snapshot
            .items("sections")
            .iter()
            .find(|s| s[".name"] == self.name)
        else {
            return false;
        };
        let Some(src) = self
            .index
            .checked_sub(1)
            .and_then(|i| sources(section).get(i))
        else {
            return false;
        };
        src.s("id").trim() == self.expected.url
            && src.s("user_agent") == self.expected.agent
            && src.s("hwid") == self.expected.hwid
            && src.s("download_section") == self.through
            && strings(&src["headers"]) == self.headers
    }
}

// Prepare all changed members before the first rename. In particular a
// full overlay during a URL/header update must not leave a new feed
// identified by the old provider's sidecars. Unchanged files retain mtime.
struct Staging(PathBuf);
impl Drop for Staging {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}
fn publish_source(
    dir: &Path,
    id: &str,
    source: &Path,
    request: &Identity,
    metadata: Option<&Value>,
) -> Result<()> {
    require(safe(id) && nonempty(source))?;
    let output = |key| file(dir, id, key);
    let tmp = dir.join(format!(".{id}.new.{}", stamp()));
    let mut writes: Vec<(&str, PathBuf)> = Vec::new();
    let mut staged = None;
    let mut stage = |key: &'static str, data: Option<&[u8]>| -> Result<()> {
        let dst = output(key);
        let exists = fs::symlink_metadata(&dst);
        if let Ok(info) = &exists {
            require(info.is_file())?;
        }
        let same = match data {
            Some(bytes) => fs::read(&dst).is_ok_and(|s| s == bytes),
            None => cache::same_bytes(&dst, source),
        };
        if same {
            if exists?.permissions().mode() & 0o777 != 0o600 {
                fs::set_permissions(&dst, fs::Permissions::from_mode(0o600))?;
            }
            return Ok(());
        }
        if staged.is_none() {
            cache::private_dir(&tmp)?;
            staged = Some(Staging(tmp.clone()));
        }
        let path = tmp.join(key);
        match data {
            Some(bytes) => replace(&path, bytes, 0o600)?,
            None => {
                let mut file = OpenOptions::new()
                    .mode(0o600)
                    .create_new(true)
                    .write(true)
                    .open(&path)?;
                io::copy(&mut fs::File::open(source)?, &mut file)?;
                file.flush()?;
                drop(file);
                require(cache::same_bytes(source, &path))?;
            }
        }
        if exists.is_ok() {
            fs::hard_link(&dst, tmp.join(format!("old.{key}")))?;
        }
        writes.push((key, dst));
        Ok(())
    };
    for (key, value) in [
        ("url", &request.url),
        ("user_agent", &request.agent),
        ("hwid", &request.hwid),
        ("headers", &request.hash),
    ] {
        stage(key, Some(value.as_bytes()))?;
    }
    if let Some(metadata) = metadata.filter(|v| metadata::extra(v)) {
        stage(
            "metadata.json",
            Some(format!("{}\n", json_text(metadata)).as_bytes()),
        )?;
    }
    stage("json", None)?;
    for (i, (key, dest)) in writes.iter().enumerate() {
        if let Err(err) = fs::rename(tmp.join(key), dest) {
            for (name, path) in writes[..i].iter().rev() {
                let old = tmp.join(format!("old.{name}"));
                if old.exists() {
                    let _ = fs::rename(old, path);
                } else {
                    remove_file(path);
                }
            }
            return Err(err.into());
        }
    }
    Ok(())
}

impl Paths {
    pub fn persist(
        &self,
        id: &str,
        source: &Path,
        request: &Identity,
        metadata: &Value,
    ) -> Result<()> {
        require(safe(id) && valid(&read_json(source)))?;
        cache::private_dir(&self.flash)?;
        let previous = Identity::load(&self.flash, id);
        publish_source(&self.flash, id, source, request, Some(metadata))?;
        if !metadata::extra(metadata)
            && (previous != *request || !metadata::extra(&read_json(self.flash_meta(id))))
        {
            remove_file(self.flash_meta(id));
        }
        Ok(())
    }
    pub fn publish(&self, id: &str, source: &Path, request: &Identity) -> Result<()> {
        publish_source(&self.tmp, id, source, request, None)
    }
    pub fn discard(&self, id: &str) {
        if safe(id) {
            for key in ["json", "user_agent", "url", "headers", "hwid"] {
                remove_file(file(&self.tmp, id, key));
            }
        }
    }
}
impl download::Client {
    pub fn restore(
        &self,
        id: &str,
        tmp: &Path,
        flash: &Path,
        expected: &Identity,
        default: &str,
    ) -> bool {
        if !safe(id) {
            return false;
        }
        if valid(&read_json(file(tmp, id, "json"))) {
            return true;
        }
        let stored = Identity::load(flash, id);
        let source = file(flash, id, "json");
        expected.equivalent(&stored, self, default)
            && valid(&read_json(&source))
            && publish_source(tmp, id, &source, &stored, None).is_ok()
    }
}
impl Session<'_> {
    pub fn current(&self, section: &Value, tmp: &Path, flash: &Path, default: &str) -> bool {
        let name = section.s(".name");
        sources(section).iter().enumerate().any(|(i, v)| {
            Profile::parse(&name, i + 1, v).is_ok_and(|profile| {
                self.client
                    .restore(&profile.id, tmp, flash, &profile.expected, default)
                    && profile.expected.equivalent(
                        &Identity::load(tmp, &profile.id),
                        &self.client,
                        default,
                    )
            })
        })
    }
    pub fn cached(&self, profile: &Profile) -> bool {
        let id = &profile.id;
        let default = self.client.agent();
        let tmp = &self.dirs.tmp;
        if !self
            .client
            .restore(id, tmp, &self.dirs.flash, &profile.expected, default)
        {
            remove_file(file(tmp, id, "json"));
            return false;
        }
        if !profile
            .expected
            .equivalent(&Identity::load(tmp, id), &self.client, default)
        {
            self.dirs.discard(id);
            return false;
        }
        true
    }
}
