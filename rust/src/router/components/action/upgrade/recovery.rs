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
fn archives(with_ru: bool, ext: &str) -> Vec<String> {
    ["backend", "app", "i18n"][..if with_ru { 3 } else { 2 }]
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
    // Only remove files belonging to this operation, even with a custom directory.
    let dir = recovery();
    if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return !exists(&dir);
    }
    for name in ["pending", "pending.new", "checksums"] {
        remove_file(dir.join(name));
    }
    for ext in ["ipk", "apk"] {
        for file in archives(true, ext) {
            remove_file(file);
        }
    }
    fs::remove_dir(dir).is_ok()
}
pub(super) struct Staged;
impl Drop for Staged {
    fn drop(&mut self) {
        if !exists(recovery().join("pending")) {
            clean();
        }
    }
}
fn correct(version: &str, installed: &str) -> bool {
    installed == version
        || installed
            .strip_prefix(version)
            .and_then(|r| r.strip_prefix("-r"))
            .and_then(decimal)
            .is_some()
}
fn refs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}
fn metadata() -> Outcome<(String, String, bool, Option<bool>)> {
    const ERR: &str = "Prokop package-set recovery marker is invalid; manual recovery required";
    let line = read(recovery().join("pending"));
    let parts: Vec<_> = line.trim().split('\t').collect();
    if !(3..=4).contains(&parts.len())
        || parts[..2].iter().any(|s| arch::stable(s).is_none())
        || parts[2..].iter().any(|s| !matches!(*s, "0" | "1"))
    {
        return Err(ERR.into());
    }
    Ok((
        parts[0].into(),
        parts[1].into(),
        parts[2] == "1",
        parts.get(3).map(|s| *s == "1"),
    ))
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
        if dry {
            cmd.arg(if self.apk { "--simulate" } else { "--noaction" });
        }
        if self.apk {
            cmd.args(["--allow-untrusted", "--force-overwrite"]);
        } else {
            cmd.args(["install", "--force-overwrite", "--force-downgrade"]);
        }
        if force {
            cmd.arg("--force-reinstall");
        }
        cmd.args(files).stdin(Stdio::null());
        cmd
    }
    fn matches_set(&self, v: &str, ru: bool) -> bool {
        PACKAGES[..if ru { 3 } else { 2 }]
            .iter()
            .all(|pkg| correct(v, &self.installed_version(pkg)))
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
            info("Prokop was stopped by the user; the restored release is not started");
            return true;
        };
        self.clear_marker();
        self.start_wait("start", &token) || service::after_stop().is_none()
    }
    fn finish_set(&mut self, state: Option<bool>) -> Outcome<()> {
        let was_running=state.ok_or("Prokop package-set service state is unknown; recovery archives retained for manual recovery")?;
        if !self.restore_service(was_running) {
            return Err(format!("Prokop package-set service state could not be restored; recovery archives retained in {}",recovery().display()));
        }
        if !clean() {
            return Err("Prokop package-set recovery metadata could not be cleared".into());
        }
        self.upgrading = false;
        Ok(())
    }
    pub(in crate::router::components::action) fn recover_opkg(&mut self) -> Outcome<()> {
        let (prev, next, ru, state) = metadata()?;
        if !self.matches_set(&next, ru) && !self.matches_set(&prev, ru) {
            let mut files = archives(ru, self.ext());
            if size(&files[0]) == 0 {
                files = archives(ru, "ipk")
            }
            if files
                .iter()
                .any(|p| !fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0))
            {
                return Err(
                    "Prokop package-set recovery archive is missing; manual recovery required"
                        .into(),
                );
            }
            let hashes = recovery().join("checksums");
            // Older releases had no digest sidecar. New transactions check
            // every archive again after a power loss, before modifying opkg.
            if exists(&hashes) {
                let sums = read(hashes);
                if sums.lines().count() != files.len()
                    || sums
                        .lines()
                        .zip(&files)
                        .any(|(hash, path)| !check_hash(hash) || sha256(path) != hash)
                {
                    return Err("Prokop package-set recovery archive checksum mismatch; manual recovery required".into());
                }
            }
            let mut restored = true;
            for f in files.iter().rev() {
                restored &= self.logged(
                    &format!("Restoring Prokop release package {}", process::base(f)),
                    &mut self.set_cmd(&[f], false, true),
                );
            }
            if !restored || !self.matches_set(&prev, ru) {
                return Err(format!(
                    "Prokop package-set rollback failed; recovery archives retained in {}",
                    recovery().display()
                ));
            }
        }
        self.finish_set(state)
    }
    pub(super) fn prepare_set(&mut self, current: &str, files: &[String]) -> Outcome<Staged> {
        let dir = recovery();
        let ru = files.len() == 3;
        if exists(dir.join("pending")) {
            return Err(
                "Prokop package-set recovery is pending; a fresh component action is required"
                    .into(),
            );
        }
        if !self.matches_set(current, ru) {
            return Err(
                "Installed Prokop package versions are inconsistent; automatic upgrade refused"
                    .into(),
            );
        }
        let previous = self
            .previous(current, ru)
            .ok_or_else(|| self.unpublished(current))?;
        if !clean() {
            return Err("Failed to clear incomplete Prokop package-set staging".into());
        }
        ensure_parent(&dir).map_err(|_| "Failed to prepare Prokop package-set recovery storage")?;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|_| "Failed to reserve Prokop package-set recovery storage")?;
        let staged = Staged;
        let old = archives(ru, self.ext());
        let mut sums = String::new();
        for (i, (asset, path)) in previous.iter().zip(&old).enumerate() {
            if !self.download(
                &asset.url,
                path,
                &asset.name,
                asset.size,
                i + 1,
                previous.len(),
            ) {
                return Err(
                    "Failed to stage previous Prokop release packages; automatic upgrade refused"
                        .into(),
                );
            }
            let hash = sha256(path);
            if hash.is_empty() || (!asset.hash.is_empty() && hash != asset.hash) {
                return Err(format!("Previous Prokop release package checksum mismatch for {}; automatic upgrade refused",asset.name));
            }
            sums.push_str(&hash);
            sums.push('\n');
        }
        replace(&dir.join("checksums"), sums.as_bytes(), 0o600)
            .map_err(|_| "Failed to save recovery checksums")?;
        let (new, old) = (refs(files), refs(&old));
        if !self.logged(
            "Checking new Prokop package set",
            &mut self.set_cmd(&new, true, false),
        ) || !self.logged(
            "Checking previous Prokop package set",
            &mut self.set_cmd(&old, true, true),
        ) {
            return Err("Prokop package-set preflight failed; automatic upgrade refused".into());
        }
        let budget = space_error(&new, &old);
        if !budget.is_empty() {
            return Err(budget);
        }
        Ok(staged)
    }
    pub(super) fn install_set(
        &mut self,
        current: &str,
        next: &str,
        files: &[String],
    ) -> Outcome<()> {
        let ru = files.len() == 3;
        let data = format!("{current}\t{next}\t{}\t{}\n", bit(ru), bit(self.running));
        let dir = recovery();
        publish(
            &dir.join("pending"),
            &dir.join("pending.new"),
            data.as_bytes(),
            0o600,
            true,
        )
        .map_err(|_| "Failed to record Prokop package-set recovery state")?;
        let done = if self.apk {
            let mut ordered = refs(files);
            ordered.rotate_left(1);
            self.logged(
                "Installing Prokop release packages",
                &mut self.set_cmd(&ordered, false, false),
            )
        } else {
            files.iter().all(|file| {
                self.logged(
                    &format!("Installing Prokop release package {}", process::base(file)),
                    &mut self.set_cmd(&[file], false, false),
                )
            })
        };
        if self.matches_set(next, ru) {
            self.finish_set(Some(self.running))?;
            if !done {
                return Err(
                    "OPKG reported an error after the complete Prokop package set was installed"
                        .into(),
                );
            }
            return Ok(());
        }
        warn("Prokop package-set upgrade failed; restoring previous release");
        self.stage("rollback");
        self.recover_opkg()?;
        Err("Prokop package-set upgrade failed; previous release restored".into())
    }
}
