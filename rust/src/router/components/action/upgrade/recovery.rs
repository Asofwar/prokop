use super::*;
use std::os::unix::fs::DirBuilderExt;

pub(in crate::router::components::action) fn recovery() -> PathBuf {
    env_or(
        "PROKOP_OPKG_RECOVERY_DIR",
        "/etc/prokop/opkg-package-set-recovery",
    )
    .into()
}
pub(in crate::router::components::action) fn space_error(new: &[&str], old: &[&str]) -> String {
    let (Some(overlay), Some(tmp)) = (download::available("/usr"), download::available("/tmp"))
    else {
        return String::new();
    };
    let bytes = |files: &[&str]| files.iter().map(size).fold(0u64, u64::saturating_add);
    let (n, o) = (bytes(new), bytes(old));
    for (label, available, required) in [
        (
            "",
            overlay,
            n.saturating_mul(3).saturating_add(o) / 1024 + 2048,
        ),
        (" in /tmp", tmp, n.saturating_add(o) / 1024 + 1024),
    ] {
        if available < required {
            return format!("Not enough free space{label} to upgrade Prokop: {available} KiB available where {required} KiB is needed");
        }
    }
    String::new()
}

fn archives(tag: &str, ru: bool, ext: &str) -> Vec<String> {
    ["core", "backend", "app", "i18n"][package_range(tag, ru)]
        .iter()
        .map(|name| {
            recovery()
                .join(format!("{name}.{ext}"))
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}
fn clean() -> bool {
    let dir = recovery();
    if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return !exists(&dir);
    }
    for name in ["pending", "pending.new", "config", "checksums"] {
        remove_file(dir.join(name));
    }
    for ext in ["ipk", "apk"] {
        for file in archives("", true, ext) {
            remove_file(file)
        }
    }
    fs::remove_dir(dir).is_ok()
}
pub(super) struct Staged {
    hashes: Vec<String>,
    config: String,
    platform: Platform,
}
impl Drop for Staged {
    fn drop(&mut self) {
        if !exists(recovery().join("pending")) {
            clean();
        }
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Pending {
    previous: String,
    next: String,
    arch: String,
    format: String,
    ru: bool,
    running: bool,
    // Older 3.x journals did not save boot policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    hashes: Vec<String>,
    config: String,
}
fn refs(files: &[String]) -> Vec<&str> {
    files.iter().map(String::as_str).collect()
}

fn parse_installed(list: &str, apk: bool) -> Outcome<[String; 4]> {
    let mut found: [String; 4] = Default::default();
    for row in list.lines() {
        let Some(first) = row.split_ascii_whitespace().next() else {
            continue;
        };
        for (i, name) in PACKAGES.iter().enumerate() {
            let value = if apk {
                // 'prokop-core' and e.g. 'prokop-extra' are not 'prokop'.
                first
                    .strip_prefix(name)
                    .and_then(|s| s.strip_prefix('-'))
                    .filter(|v| v.as_bytes().first().is_some_and(u8::is_ascii_digit))
                    .and_then(|v| v.split(':').next())
            } else {
                row.trim()
                    .strip_prefix(name)
                    .and_then(|s| s.strip_prefix(" - "))
                    .and_then(|s| s.split_ascii_whitespace().next())
            };
            if let Some(version) = value {
                if !found[i].is_empty() {
                    return Err(format!(
                        "Duplicate {name} version in installed package list"
                    ));
                }
                found[i] = version.to_owned();
                break;
            }
        }
    }
    Ok(found)
}

#[test]
fn release_components_are_distinct() {
    let list="prokop-core-3.0.0_pre5-r1 arm {prokop}\nprokop-other-1-r1 arm [installed]\nprokop-3.0.0_pre5-r1:arm [installed]\nluci-app-prokop-3.0.0_pre5-r1 arm\n";
    assert_eq!(
        parse_installed(list, true).unwrap(),
        ["3.0.0_pre5-r1", "3.0.0_pre5-r1", "3.0.0_pre5-r1", ""]
    );
    assert!(parse_installed(&list.repeat(2), true).is_err());
    assert_eq!(
        parse_installed("prokop-core - 3.0.0~dev5-1\nprokop - 2.37.0-1\n", false).unwrap(),
        ["3.0.0~dev5-1", "2.37.0-1", "", ""]
    );
}

impl Action<'_> {
    pub(in crate::router::components::action) fn set_cmd(
        &self,
        files: &[&str],
        dry: bool,
        force: bool,
    ) -> Command {
        let mut cmd = if self.apk {
            command("apk", &["add"])
        } else {
            Command::new("opkg")
        };
        if self.offline {
            cmd.env("PROKOP_INSTALL_OFFLINE", "1");
            if self.apk {
                cmd.arg("--no-network");
            }
        }
        if dry {
            cmd.arg(if self.apk { "--simulate" } else { "--noaction" });
        }
        if self.apk {
            cmd.args(["--allow-untrusted", "--force-overwrite"]);
        } else {
            cmd.args(["install", "--force-overwrite", "--force-downgrade"]);
            if force {
                cmd.arg("--force-reinstall");
            }
        }
        cmd.args(files).stdin(Stdio::null());
        if let Some(base) = self.constants["PROKOP_MIRROR_BASE_URL"].as_str() {
            cmd.env("PROKOP_MIRROR_BASE_URL", base);
        }
        cmd
    }

    /// Read a single package database snapshot. Separate queries can disagree
    /// during a concurrent index refresh, and a failed lookup must never turn
    /// an upgrade into a first installation without rollback files.
    pub(in crate::router::components::action) fn installed_set(&self) -> Outcome<[String; 4]> {
        let mut manager = if self.apk {
            command("apk", &["list", "--installed"])
        } else {
            command("opkg", &["list-installed"])
        };
        if self.offline && self.apk {
            manager.arg("--no-network");
        }
        for retry in 0..3 {
            if retry > 0 {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            if let Some(list) = capture(&mut manager).filter(|s| !s.trim().is_empty()) {
                return parse_installed(&list, self.apk);
            }
        }
        Err(
            "Could not read the installed package list. Retry after the package manager finishes"
                .into(),
        )
    }
    pub(in crate::router::components::action) fn matches_set(&self, tag: &str, ru: bool) -> bool {
        let expected = if tag == v2::TAG {
            tag.to_owned()
        } else if let Some(v) = Version::parse(tag) {
            v.internal(self.ext())
        } else {
            return false;
        };
        let Ok(versions) = self.installed_set() else {
            return false;
        };
        versions.iter().enumerate().all(|(i, actual)| {
            if (i == 3 && !ru) || (i == 0 && tag == v2::TAG) {
                actual.is_empty()
            } else {
                actual == &expected
            }
        })
    }
    #[cfg(feature = "test-fixtures")]
    pub(in crate::router::components::action) fn test_restore_service(&mut self) -> bool {
        self.restore_service(true)
    }

    fn restore_service(&mut self, was_running: bool) -> bool {
        let live = self.running_now();
        if !was_running {
            return !live
                || (silent(
                    command(&service_init(), &["stop"]).env("PROKOP_STOP_SOURCE", "component"),
                ) && !self.running_now());
        }
        if live {
            return true;
        }
        let Some(token) = service::after_stop() else {
            info("Prokop was stopped by the user during upgrade");
            return true;
        };
        self.clear_marker();
        self.start_wait("start", &token) || service::after_stop().is_none()
    }
    fn restore_boot(&self, enabled: Option<bool>) -> bool {
        enabled.is_none_or(|want| {
            let init = service_init();
            quiet(&init, &["enabled"]) == want
                || (quiet(&init, &[if want { "enable" } else { "disable" }])
                    && quiet(&init, &["enabled"]) == want)
        })
    }

    fn finish_set(&mut self) -> Outcome<()> {
        self.upgrading = false;
        if clean() {
            Ok(())
        } else {
            Err("Could not remove recovery files".into())
        }
    }
    pub(in crate::router::components::action) fn recover_set(&mut self) -> Outcome<()> {
        // An uncommitted change, including an interrupted service start,
        // is always rolled back. Never start an inconsistent package set.
        // All previous packages have already been staged. During recovery
        // DNS or the uplink may still be down, including after a reboot.
        self.offline = true;
        self.upgrading = false;
        let dir = recovery();
        let platform = Platform::detect(self.ext())?;
        let pending: Pending = serde_json::from_str(&read(dir.join("pending")))
            .map_err(|_| "Invalid package-set recovery marker")?;
        let previous = &pending.previous;
        let files = archives(previous, pending.ru, self.ext());
        if pending.format != self.ext()
            || pending.arch != platform.arch
            || (previous != v2::TAG && Version::parse(previous).is_none())
            || (pending.next != v2::TAG && Version::parse(&pending.next).is_none())
            || (previous == v2::TAG
                && (pending.next == v2::TAG || pending.hashes != v2::hashes(self.apk, pending.ru)))
            || pending.hashes.len() != files.len()
            || !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir())
        {
            return Err("Recovery set is incompatible with this router".into());
        }
        let intact = |path: &str, hash: &str| {
            check_hash(hash)
                && fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
                && sha256(path) == hash
        };
        let config = dir.join("config");
        if !intact(&config.to_string_lossy(), &pending.config)
            || files
                .iter()
                .zip(&pending.hashes)
                .any(|(f, h)| !intact(f, h))
        {
            return Err("Package-set recovery checksum mismatch. Recovery files retained".into());
        }
        if uci::pending(&uci::package(), "PROKOP_UPGRADE_UCI_SAVEDIR") {
            return Err("Save or discard pending Prokop changes before recovery".into());
        }
        // A saved edit can land between an interrupted install and --recover.
        // Preserve it outside the journal before package hooks or rollback
        // can overwrite the active file.
        if exists(config_file()) && sha256(&config_file()) != pending.config {
            backup_as("before-recovery.tar.gz")?;
        }
        if self.running_now() {
            self.stop_for_upgrade()?;
            self.upgrading = false;
        }
        if !pending.ru && !self.installed_set()?[3].is_empty() {
            let mut cmd = if self.apk {
                command("apk", &["del", PACKAGES[3]])
            } else {
                command("opkg", &["remove", PACKAGES[3]])
            };
            if self.apk && self.offline {
                cmd.arg("--no-network");
            }
            if !self.logged("Removing added translation", &mut cmd) {
                return Err("Could not revert translation".into());
            }
        }
        if !self.matches_set(previous, pending.ru)
            && !self.logged(
                "Restoring Prokop package set",
                &mut self.set_cmd(&refs(&files), false, true),
            )
        {
            return Err(format!(
                "Package rollback failed. Recovery files retained in {}",
                dir.display()
            ));
        }
        if previous == v2::TAG {
            self.remove_v3_core(pending.ru)?;
        }
        if !self.matches_set(previous, pending.ru) {
            return Err("Installed versions differ after rollback".into());
        }
        let bytes = fs::read(&config).map_err(|e| e.to_string())?;
        if sha256(&config_file()) != pending.config {
            durable(config_file(), &bytes, 0o600).map_err(|e| e.to_string())?;
        }
        if !self.restore_boot(pending.enabled) || !self.restore_service(pending.running) {
            return Err("Service state could not be restored. Recovery files retained".into());
        }
        self.finish_set()?;
        refresh();
        clear();
        Ok(())
    }
    pub(super) fn prepare_set(
        &mut self,
        current: &str,
        files: &[String],
        previous: &[String],
    ) -> Outcome<Staged> {
        let dir = recovery();
        let ru = previous.len() == package_range(current, true).len();
        if exists(dir.join("pending")) {
            return Err("Package recovery is pending".into());
        }
        if !self.matches_set(current, ru) {
            return Err("Installed Prokop package versions are inconsistent".into());
        }
        let platform = Platform::detect(self.ext())?;
        let budget = space_error(&refs(files), &refs(previous));
        if !budget.is_empty() {
            return Err(budget);
        }
        if !clean() {
            return Err("Failed to clear incomplete package staging".into());
        }
        ensure_parent(&dir).map_err(|_| "Cannot create package-set directory")?;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|_| "Cannot reserve package-set directory")?;
        let mut staged = Staged {
            platform,
            hashes: vec![],
            config: String::new(),
        };
        let old = archives(current, ru, self.ext());
        let save = |from: &str, to: &Path| -> Outcome {
            fs::copy(from, to).map_err(|e| e.to_string())?;
            fs::File::open(to)
                .and_then(|f| f.sync_all())
                .map_err(|e| e.to_string())?;
            let hash = sha256(&to.to_string_lossy());
            if hash.is_empty() || hash != sha256(from) {
                return Err("Staged rollback file differs from source".into());
            }
            Ok(hash)
        };
        for (src, dest) in previous.iter().zip(&old) {
            staged.hashes.push(save(src, Path::new(dest))?);
        }
        staged.config = save(&config_file(), &dir.join("config"))?;
        if !self.logged(
            "Checking new Prokop package set",
            &mut self.set_cmd(&refs(files), true, false),
        ) || !self.logged(
            "Checking previous Prokop package set",
            &mut self.set_cmd(&refs(&old), true, true),
        ) {
            return Err("Prokop package-set preflight failed before stop".into());
        }
        Ok(staged)
    }
    pub(super) fn install_set(
        &mut self,
        current: &str,
        next: &str,
        files: &[String],
        ru: bool,
        stage: &Staged,
    ) -> Outcome<()> {
        let dir = recovery();
        let pending = Pending {
            previous: current.into(),
            next: next.into(),
            arch: stage.platform.arch.clone(),
            format: self.ext().into(),
            ru,
            running: self.running,
            enabled: (current == v2::TAG || next == v2::TAG)
                .then(|| quiet(&service_init(), &["enabled"])),
            hashes: stage.hashes.clone(),
            config: stage.config.clone(),
        };
        let data = serde_json::to_vec(&pending).map_err(|e| e.to_string())?;
        if sha256(&config_file()) != stage.config
            || uci::pending(&uci::package(), "PROKOP_UPGRADE_UCI_SAVEDIR")
        {
            return Err("Configuration changed during preflight".into());
        }
        publish(
            &dir.join("pending"),
            &dir.join("pending.new"),
            &data,
            0o600,
            true,
        )
        .map_err(|_| "Failed to record package-set recovery state")?;
        self.stage("stop");
        if let Err(e) = self.stop_for_upgrade() {
            clean();
            return Err(e);
        }
        if sha256(&config_file()) != stage.config
            || uci::pending(&uci::package(), "PROKOP_UPGRADE_UCI_SAVEDIR")
        {
            clean();
            return Err("Configuration changed while stopping Prokop".into());
        }
        self.stage("install");
        let done = self.logged(
            "Installing Prokop package set",
            &mut self.set_cmd(&refs(files), false, false),
        );
        self.stage("check");
        let next_ru = files.len() == package_range(next, true).len();
        if done
            && (next != v2::TAG || self.remove_v3_core(next_ru).is_ok())
            && self.matches_set(next, next_ru)
            && self.restore_boot(pending.enabled)
            && self.restore_service(self.running)
        {
            return self.finish_set();
        }
        warn("Installation or startup failed. Restoring previous release");
        self.stage("rollback");
        self.recover_set()?;
        Err("Prokop upgrade failed. Previous release and configuration restored".into())
    }
}
