//! Fetch the candidate and the complete rollback set before stopping
//! Prokop. Persist the transaction before giving control to opkg or apk.
mod recovery;
mod stop;
use super::*;
use bundle::{Platform, Version, PACKAGES};
pub(super) use recovery::{recovery, space_error};
use release::Asset;

// The legacy set has no separate core. The translation is optional on both sides.
fn package_range(tag: &str, ru: bool) -> std::ops::Range<usize> {
    usize::from(tag == v2::TAG)..if ru { 4 } else { 3 }
}

fn cache_version(v: &str) {
    if !v.is_empty() && release::field(v) {
        let _ = replace(
            Path::new(&latest_cache()),
            format!("{v}\n{}\n", now().as_secs()).as_bytes(),
            0o600,
        );
    }
}
fn valid_repo(repo: &str) -> bool {
    repo.split('/').count() == 2
        && repo.split('/').all(|s| {
            !matches!(s, "" | "." | "..")
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
}
pub(super) fn backup() -> Outcome<()> {
    backup_as("configuration.tar.gz")
}

fn backup_as(archive: &str) -> Outcome<()> {
    const FAILED: &str = "Failed to back up Prokop configuration";
    let config = PathBuf::from(config_file());
    let folder = config.parent().and_then(|p| p.to_str()).ok_or(FAILED)?;
    let name = config.file_name().and_then(|p| p.to_str()).ok_or(FAILED)?;
    let dir = PathBuf::from(env_or("PROKOP_BACKUP_DIR", "/etc/prokop-backups"));
    let dir = dir.as_path();
    fs::create_dir_all(dir).map_err(|_| FAILED)?;
    if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return Err(FAILED.into());
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|_| FAILED)?;
    let path = Temp(
        output(
            "mktemp",
            &[&dir.join(".configuration.XXXXXX").to_string_lossy()],
        )
        .trim()
        .into(),
    );
    let dest = dir.join(archive);
    if path.0.is_empty()
        || !quiet("tar", &["-czf", &path.0, "-C", folder, name])
        || !quiet("tar", &["-tzf", &path.0])
        || fs::set_permissions(&path.0, fs::Permissions::from_mode(0o600)).is_err()
        || fs::File::open(&path.0).and_then(|f| f.sync_all()).is_err()
        || fs::rename(&path.0, &dest).is_err()
        || fs::File::open(dir).and_then(|f| f.sync_all()).is_err()
    {
        return Err(FAILED.into());
    }
    info(&format!("Prokop configuration backup: {}", dest.display()));
    Ok(())
}
pub(super) fn refresh() {
    if !exists("/etc/init.d/rpcd") {
        return;
    }
    for dir in ["/var", "/tmp"] {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with("luci-indexcache")
            {
                remove_file(entry.path());
            }
        }
    }
    remove_tree("/tmp/luci-modulecache");
    if exists("/etc/init.d/rpcd") && !quiet("/etc/init.d/rpcd", &["reload"]) {
        quiet("/etc/init.d/rpcd", &["restart"]);
    }
}
impl Action<'_> {
    fn release_base(&self) -> String {
        self.constants
            .s("PROKOP_RELEASE_BASE_URL")
            .trim_end_matches('/')
            .into()
    }
    fn repo(&self) -> String {
        self.constants.s("PROKOP_RELEASE_REPO")
    }
    fn current(&self) -> String {
        env_or("PROKOP_VERSION", &self.constants.s("PROKOP_VERSION"))
    }
    fn asset(&self, doc: &Value, platform: &Platform, tag: &str) -> Option<Asset> {
        let mut asset = platform.select(doc, tag)?;
        let base = self.release_base();
        let repo = self.repo();
        let path = format!("/releases/{tag}/{}", asset.name);
        let github = format!(
            "https://github.com/{repo}/releases/download/{tag}/{}",
            asset.name
        );
        if base.starts_with("https://")
            && (asset.url == path || asset.url == format!("{base}{path}"))
        {
            asset.url = format!("{base}{path}");
        } else if !valid_repo(&repo) || !asset.url.eq_ignore_ascii_case(&github) {
            return None;
        }
        Some(asset)
    }
    fn page(&self, tag: &str, _: &str) -> String {
        let repo = self.repo();
        if valid_repo(&repo) && Version::parse(tag).is_some() {
            format!("https://github.com/{repo}/releases/tag/{tag}")
        } else {
            String::new()
        }
    }
    pub(super) fn parse_catalog(&self, doc: &Value, ext: &str) -> Vec<Value> {
        let Ok(platform) = Platform::detect(ext) else {
            return vec![];
        };
        let current = Version::parse(&self.current());
        let releases = match doc.as_array() {
            Some(list) => list.as_slice(),
            None if doc["format"] == 3 => doc.items("releases"),
            _ => return vec![],
        };
        let mut unique = std::collections::BTreeMap::new();
        for release in releases {
            let tag = release.s("tag_name");
            let Some(version) = Version::parse(&tag) else {
                continue;
            };
            if !version.visible_to(current) {
                continue;
            }
            if self.asset(release, &platform, &tag).is_some() {
                unique
                    .entry(version)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(release.clone()));
            }
        }
        unique.into_values().rev().flatten().collect()
    }
    fn catalog(&self) -> Vec<Value> {
        let base = self.release_base();
        if base.starts_with("https://") {
            let raw = self.http(&format!("{base}/updates/releases.json"));
            if let Ok(doc) = serde_json::from_str(&raw) {
                let catalog = self.parse_catalog(&doc, self.ext());
                if !catalog.is_empty() {
                    return catalog;
                }
            }
        }
        let repo = self.repo();
        if !valid_repo(&repo) {
            return vec![];
        }
        self.github(&repo, "?per_page=30")
            .map(|doc| self.parse_catalog(&doc, self.ext()))
            .unwrap_or_default()
    }
    fn latest_doc(&self) -> Value {
        self.catalog().into_iter().next().unwrap_or_default()
    }
    pub(super) fn latest_json(&self) -> String {
        json_text(&self.latest_doc())
    }
    pub(in crate::router::components::action) fn releases(&self) -> u8 {
        let rows: Vec<_> = self
            .catalog()
            .iter()
            .filter_map(|r| {
                let tag = r.s("tag_name");
                let channel = Version::parse(&tag)?.channel();
                Some(json!({"version": tag, "channel": channel}))
            })
            .collect();
        let empty = rows.is_empty();
        let mut answer = json!({"success":!empty,"releases":rows});
        if empty {
            answer["reason"] = "failure".into();
            answer["message"] = "No Prokop release could be listed".into();
        }
        println!("{}", json_text(&answer));
        u8::from(empty)
    }
    pub(in crate::router::components::action) fn check_prokop(&mut self) -> Outcome {
        let doc = self.latest_doc();
        let (v, current) = (doc.s("tag_name"), self.current());
        self.report.versions(
            &current,
            if v.is_empty() { "unknown" } else { &v },
            &self.page(&v, &doc.s("html_url")),
        );
        if v.is_empty() || v == "unknown" {
            return Err("Failed to check Prokop updates".into());
        }
        cache_version(&v);
        let order = if let Some(local) = Version::parse(&current) {
            local.cmp(&Version::parse(&v).ok_or("Failed to compare Prokop versions")?)
        } else {
            Ordering::Greater
        };
        let (status, message) = match order {
            Ordering::Less => ("outdated", "Update is available"),
            Ordering::Equal => ("latest", "Latest version is installed"),
            Ordering::Greater => ("dev", "Installed version is newer than release"),
        };
        self.report.status = status.into();
        info(&format!("Prokop {current} -> {v}: {message}"));
        Ok(message.into())
    }

    pub(super) fn published(&self, tag: &str, platform: &Platform) -> Outcome<Asset> {
        Version::parse(tag).ok_or("Invalid Prokop release")?;
        if let Some(asset) = self
            .catalog()
            .iter()
            .find(|r| r["tag_name"] == tag)
            .and_then(|r| self.asset(r, platform, tag))
        {
            return Ok(asset);
        }
        let repo = self.repo();
        if valid_repo(&repo) {
            if let Some(asset) = self
                .github(&repo, &format!("/tags/{tag}"))
                .and_then(|doc| self.asset(&doc, platform, tag))
            {
                return Ok(asset);
            }
        }
        Err(format!(
            "No verified {} release bundle. The installation was not changed.",
            platform.name(tag)
        ))
    }
    pub(super) fn fetch_set(&self, platform: &Platform, asset: &Asset) -> Outcome<Vec<String>> {
        self.download_space(&asset.name, asset.size, 3)?;
        let archive = Temp(self.file(&asset.name));
        if !self.download(&asset.url, &archive.0, &asset.name, asset.size, 1, 1)
            || (asset.size > 0 && size(&archive.0) != asset.size)
        {
            return Err(format!("Failed to download {}", asset.name));
        }
        self.stage("verify");
        self.local_set(platform, &asset.tag, Path::new(&archive.0), &asset.hash)
    }
    pub(super) fn local_set(
        &self,
        platform: &Platform,
        tag: &str,
        file: &Path,
        hash: &str,
    ) -> Outcome<Vec<String>> {
        use std::os::unix::fs::DirBuilderExt;
        let dir = PathBuf::from(self.file("bundle"));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| e.to_string())?;
        platform.unpack(tag, file, hash, &dir)
    }
    pub(super) fn install_prokop(&mut self) -> Outcome {
        let current = self.current();
        let local = Version::parse(&current).ok_or("Unsupported installed version")?;
        self.report.versions(&current, self.version, "");
        let platform = Platform::detect(self.ext())?;
        let doc = self
            .catalog()
            .into_iter()
            .find(|r| self.version.is_empty() || r["tag_name"] == self.version)
            .ok_or("No compatible Prokop release")?;
        let tag = doc.s("tag_name");
        let version = Version::parse(&tag).ok_or("Invalid Prokop version")?;
        if self.version.is_empty() {
            cache_version(&tag);
            if version <= local {
                return Err("No newer Prokop release is available".into());
            }
        }
        let asset = self
            .asset(&doc, &platform, &tag)
            .ok_or("Release archive is invalid")?;
        self.report.latest = tag.clone();
        self.report.page = self.page(&tag, "");
        let files = self.fetch_set(&platform, &asset)?;
        let previous = self.published(&current, &platform)?;
        let old = self.fetch_set(&platform, &previous)?;
        self.change_set(&current, &tag, &files, &old, false)?;
        self.report.current = tag;
        self.report.status = "latest".into();
        self.report.changed("Prokop has been installed")
    }
    pub(super) fn change_set(
        &mut self,
        current: &str,
        tag: &str,
        files: &[String],
        old: &[String],
        ru: bool,
    ) -> Outcome<()> {
        if uci::pending(&uci::package(), "PROKOP_UPGRADE_UCI_SAVEDIR") {
            return Err("Save or discard pending Prokop changes before upgrading".into());
        }
        self.stage("prepare");
        let current_ru = !self.installed_set()?[3].is_empty();
        let files = files
            .get(..package_range(tag, current_ru || ru).len())
            .ok_or("Incomplete target set")?;
        let old = old
            .get(..package_range(current, current_ru).len())
            .ok_or("Incomplete previous set")?;
        let staged = self.prepare_set(current, files, old)?;
        self.stage("backup");
        if tag == v2::TAG {
            backup_as("before-downgrade.tar.gz")?;
        } else {
            backup()?;
        }
        self.capture_before_upgrade();
        self.install_set(current, tag, files, current_ru, &staged)?;
        refresh();
        clear();
        Ok(())
    }
}
