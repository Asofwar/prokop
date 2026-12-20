//! Fetch the candidate and the complete rollback set before stopping
//! Prokop. Persist the transaction before giving control to opkg or apk.
mod recovery;
mod stop;
use super::*;
pub(super) use recovery::{recovery, space_error};
use release::Asset;
const PACKAGES: [&str; 3] = ["prokop", "luci-app-prokop", "luci-i18n-prokop-ru"];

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
fn backup() -> Outcome<()> {
    const FAILED: &str = "Failed to back up Prokop configuration";
    let dir = Path::new("/etc/prokop-backups");
    fs::create_dir_all(dir).map_err(|_| FAILED)?;
    if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return Err(FAILED.into());
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|_| FAILED)?;
    let path = Temp(
        output("mktemp", &["/etc/prokop-backups/.configuration.XXXXXX"])
            .trim()
            .into(),
    );
    let dest = dir.join("configuration.tar.gz");
    if path.0.is_empty()
        || !quiet("tar", &["-czf", &path.0, "-C", "/etc/config", "prokop"])
        || !quiet("tar", &["-tzf", &path.0])
        || fs::set_permissions(&path.0, fs::Permissions::from_mode(0o600)).is_err()
        || fs::rename(&path.0, &dest).is_err()
    {
        return Err(FAILED.into());
    }
    info(&format!("Prokop configuration backup: {}", dest.display()));
    Ok(())
}
fn refresh() {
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
    quiet("killall", &["-HUP", "rpcd"]);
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
    pub(in crate::router::components::action) fn latest_json(&self) -> String {
        let base = self.release_base();
        if !base.is_empty() {
            let raw = self.http(&format!("{base}/updates/latest.json"));
            if let Ok(doc) = serde_json::from_str::<Value>(&raw) {
                let v = doc.s("tag_name");
                if !v.is_empty() && release::field(&v) && release::field(&doc.s("html_url")) {
                    return raw;
                }
            }
        }
        let repo = self.repo();
        if !valid_repo(&repo) {
            return String::new();
        }
        let raw = self.http(&format!(
            "https://api.github.com/repos/{repo}/releases/latest"
        ));
        if serde_json::from_str(&raw).is_ok_and(|v| release::ok(&v)) {
            raw
        } else {
            String::new()
        }
    }
    fn latest_doc(&self) -> Value {
        serde_json::from_str(&self.latest_json()).unwrap_or_default()
    }
    fn page(&self, v: &str, fallback: &str) -> String {
        let repo = self.repo();
        if valid_repo(&repo) && arch::stable(v).is_some() {
            format!("https://github.com/{repo}/releases/tag/{v}")
        } else {
            download::url(&self.release_base(), fallback)
        }
    }
    pub(in crate::router::components::action) fn parse_catalog(
        &self,
        doc: &Value,
        ext: &str,
    ) -> Vec<Value> {
        if doc["format"] != 1 || !matches!(ext, "apk" | "ipk") {
            return vec![];
        }
        let base = self.release_base();
        doc.items("releases")
            .iter()
            .filter(|r| {
                let tag = r.s("tag_name");
                arch::stable(&tag).is_some()
                    && PACKAGES.iter().all(|pkg| {
                        let name = format!("{pkg}_{tag}.{ext}");
                        let suffix = format!("/releases/{tag}/{name}");
                        let mut entries = r.items("assets").iter().filter(|a| a["name"] == name);
                        let Some(a) = entries.next() else {
                            return false;
                        };
                        let hash = a.s("sha256");
                        entries.next().is_none()
                            && check_hash(&hash)
                            && !hash.bytes().any(|b| b.is_ascii_uppercase())
                            && (a["browser_download_url"] == suffix
                                || a["browser_download_url"] == format!("{base}{suffix}"))
                    })
            })
            .cloned()
            .collect()
    }
    fn catalog(&self) -> Vec<Value> {
        let base = self.release_base();
        if base.is_empty() {
            return vec![];
        }
        let raw = self.http(&format!("{base}/updates/releases.json"));
        self.parse_catalog(&serde_json::from_str(&raw).unwrap_or_default(), self.ext())
    }
    pub(in crate::router::components::action) fn releases(&self) -> u8 {
        let rows: Vec<_> = self
            .catalog()
            .iter()
            .map(|r| json!({"version":r["tag_name"],"channel":"stable"}))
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
        let order = if let Some(local) = arch::stable(&current) {
            local.cmp(&arch::stable(&v).ok_or("Failed to compare Prokop versions")?)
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
    fn plan(&self, doc: &Value, version: &str, i18n: bool) -> Option<Vec<Asset>> {
        let mut items = release::plan(doc, version, self.ext(), i18n)?;
        let base = self.release_base();
        for item in &mut items {
            item.url = download::url(&base, &item.url);
        }
        Some(items)
    }
    fn previous(&self, v: &str, i18n: bool) -> Option<Vec<Asset>> {
        arch::stable(v)?;
        if let Some(plan) = self
            .catalog()
            .iter()
            .find(|r| r["tag_name"] == v)
            .and_then(|r| self.plan(r, v, i18n))
        {
            return Some(plan);
        }
        let repo = self.repo();
        if !valid_repo(&repo) {
            return None;
        }
        self.plan(&self.github(&repo, &format!("/tags/{v}"))?, v, i18n)
    }
    fn unpublished(&self, current: &str) -> String {
        let mut message=format!("Installed Prokop {current} is not published in this Prokop channel, so it cannot be staged for rollback; automatic upgrade refused");
        let (base, repo) = (self.release_base(), self.repo());
        let url = if !base.is_empty() {
            base
        } else if valid_repo(&repo) {
            format!("https://github.com/{repo}/releases/latest/download")
        } else {
            return message;
        };
        if url.starts_with("https://")
            && url
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b":/_.-".contains(&c))
        {
            message.push_str(&format!(". Run the one-line installer to switch this router to this fork: wget -qO- {url}/install.sh | sh"));
        }
        message
    }
    fn download_set(&self, assets: &[Asset]) -> Outcome<Vec<String>> {
        let files: Vec<_> = assets.iter().map(|item| self.path(&item.name)).collect();
        if let Some(item) = assets.iter().find(|a| !check_hash(&a.hash)) {
            return Err(format!(
                "Release metadata has no SHA-256 for {}; automatic upgrade refused",
                item.name
            ));
        }
        for (i, (item, path)) in assets.iter().zip(&files).enumerate() {
            if !self.download(&item.url, path, &item.name, item.size, i + 1, assets.len()) {
                return Err("Failed to download Prokop release packages".into());
            }
        }
        self.stage("verify");
        for (item, path) in assets.iter().zip(&files) {
            if !self.verified(path, &item.hash) {
                return Err(format!(
                    "Release package checksum mismatch for {}; automatic upgrade refused",
                    item.name
                ));
            }
        }
        Ok(files)
    }
    pub(in crate::router::components::action) fn install_prokop(&mut self) -> Outcome {
        let current = self.current();
        self.report.versions(&current, self.version, "");
        let selected = !self.version.is_empty();
        let doc = if selected {
            self.catalog()
                .into_iter()
                .find(|r| r["tag_name"] == self.version)
                .ok_or("Selected release is unavailable or incompatible")?
        } else {
            self.latest_doc()
        };
        let v = doc.s("tag_name");
        if v.is_empty() || v == "unknown" {
            self.report.latest = "unknown".into();
            return Err("Failed to resolve Prokop release".into());
        }
        if !selected {
            cache_version(&v);
        }
        self.report.latest = v.clone();
        info(&format!("Resolving Prokop release {v} packages"));
        let assets = self
            .plan(&doc, &v, self.installed(PACKAGES[2]))
            .ok_or("Failed to resolve Prokop release packages")?;
        self.report.page = self.page(&v, &doc.s("html_url"));
        let paths = self.download_set(&assets)?;
        if selected {
            self.stage("backup");
            backup()?;
        }
        self.stage("prepare");
        let _staged = self.prepare_set(&current, &paths)?;
        self.capture_before_upgrade();
        self.stage("stop");
        self.stop_for_upgrade()?;
        self.stage("install");
        self.install_set(&current, &v, &paths)?;
        self.upgrading = false;
        self.stage("restart");
        refresh();
        let restarted = (self.running && (self.running_now() || service::after_stop().is_none()))
            || self.restart();
        self.stage("check");
        clear();
        let installed = self.installed_version("prokop");
        self.report.current = if installed.is_empty() { v } else { installed };
        if !restarted {
            return Err(if self.refused {
                format!("Prokop has been installed, but {}", self.refused_text())
            } else {
                "Prokop has been installed, but did not start again".into()
            });
        }
        self.report.status = "latest".into();
        info(&format!("Prokop updated to {}", self.report.current));
        self.report.changed("Prokop has been installed")
    }
}
