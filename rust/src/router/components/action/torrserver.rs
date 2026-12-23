use super::*;
use crate::router::torrserver::{asset_arch, binary_version, select, version_key, Server};

const FOREIGN: &str =
    "Another TorrServer is installed or running on this router; Prokop does not replace it";
const MISSING: &str = "TorrServer is not installed";
const APPLY_FAILED: &str = "TorrServer did not take the recommended settings";
const APPLIED: &str = "Recommended TorrServer settings have been applied";
const HASH: &str = "The installed TorrServer binary does not match the checksum Prokop recorded";

fn old(path: &str) -> String {
    format!("{path}.prokop-old")
}
fn discard(s: &Server) {
    remove_file(old(&s.bin));
    remove_file(old(&s.marker));
}
// Preserve the backup on any error. A later call can resume even if the
// first rename succeeded and only the saved marker is left.
fn restore(s: &Server) -> bool {
    for file in [&s.bin, &s.marker] {
        if exists(old(file)) && fs::rename(old(file), file).is_err() {
            return false;
        }
    }
    s.managed(true).is_some()
}
fn recover(s: &Server) -> Outcome<()> {
    remove_file(format!("{}.prokop-new", s.bin));
    remove_file(format!("{}.tmp", s.marker));
    if exists(old(&s.bin)) || exists(old(&s.marker)) {
        if s.managed(true).is_none() {
            warn("Restoring the TorrServer kept aside by an update that did not finish");
            if !restore(s) {
                return Err("Failed to restore the previous TorrServer files".into());
            }
        }
        discard(s);
    } else if exists(&s.marker) && !exists(&s.bin) {
        remove_file(&s.marker)
    }
    Ok(())
}
fn rollback(s: &Server, had_backup: bool) -> bool {
    if had_backup {
        return restore(s);
    }
    remove_file(&s.bin);
    remove_file(&s.marker);
    !exists(&s.bin) && !exists(&s.marker)
}
fn start(s: &Server) -> bool {
    quiet(&s.init, &["enable"]) && quiet(&s.init, &["restart"])
}
fn ready(router: &Router, s: &Server, v: &str) -> bool {
    start(s) && s.wait_running(router, number_env("PROKOP_TORRSERVER_START_TIMEOUT", 30), v)
}
fn database(s: &Server) -> bool {
    [&s.dir, &s.data].iter().any(|d| {
        ["config.db", "settings.json"]
            .iter()
            .any(|name| exists(Path::new(d).join(name)))
    })
}

impl Action<'_> {
    fn ts_follow(&self) {
        if self
            .router
            .settings()
            .is_ok_and(|s| s.on("torrserver_direct_enabled"))
        {
            self.ok(DIRECT, &["reconcile"]);
        }
        clear();
    }
    fn ts_status(&mut self, s: &Server) -> Outcome<Value> {
        if !matches!(self.op, "check_update" | "apply_settings") {
            recover(s)?;
        }
        let status = s.status(self.router, false);
        self.report.current = status.s("version");
        if matches!(self.op, "start" | "apply_settings") {
            if !status.on("installed") {
                return Err(MISSING.into());
            }
            if status.on("foreign") {
                return Err(FOREIGN.into());
            }
        }
        Ok(status)
    }
    pub(super) fn torr_start(&mut self) -> Outcome {
        let s = Server::new();
        let status = self.ts_status(&s)?;
        if status.on("running") {
            return Ok("TorrServer is already running".into());
        }
        if s.managed(true).is_none() {
            return Err(format!("{HASH}; it was not started"));
        }
        if !ready(self.router, &s, &self.report.current) {
            return Err(format!("TorrServer {} did not start", self.report.current));
        }
        self.ts_follow();
        self.report.changed("TorrServer has been started")
    }
    fn apply_now(&self, args: &[&str]) -> bool {
        self.router.fixture(TS, args).map_or_else(
            || Server::new().apply_now(self.router, arg(args, 1)).is_ok(),
            |mut cmd| silent(&mut cmd),
        )
    }
    pub(super) fn torr_apply(&mut self) -> Outcome {
        if !self.ts_status(&Server::new())?.on("running") {
            return Err("TorrServer is stopped; start it to apply the settings".into());
        }
        if !self.apply_now(&["apply-recommended-now"]) {
            return Err(APPLY_FAILED.into());
        }
        info(APPLIED);
        self.report.changed(APPLIED)
    }
    pub(super) fn torr_remove(&mut self) -> Outcome {
        let s = Server::new();
        if !self.ts_status(&s)?.on("installed") {
            if fs::symlink_metadata(&s.bin).is_ok() {
                return Err(
                    "This TorrServer was not installed by Prokop and was not removed".into(),
                );
            }
            if exists(&s.init) {
                quiet(&s.init, &["disable"]);
            }
            return Ok("TorrServer is already removed".into());
        }
        if s.managed(true).is_none() {
            return Err(format!("{HASH}; it was not removed"));
        }
        if exists(&s.init) {
            if !quiet(&s.init, &["stop"]) {
                return Err("Failed to stop TorrServer".into());
            }
            quiet(&s.init, &["disable"]);
        }
        fs::remove_file(&s.bin).map_err(|_| "Failed to remove TorrServer")?;
        remove_file(&s.marker);
        clear();
        self.report.changed(format!(
            "TorrServer has been removed; its settings stay in {}",
            s.dir
        ))
    }
    fn ts_release(&self) -> Outcome<Value> {
        let arch = asset_arch(
            arch::release(&arch::system_release(), "DISTRIB_ARCH").unwrap_or_default(),
            output("uname", &["-m"]).trim(),
        );
        if arch.is_empty() {
            return Err("TorrServer publishes no build for this router's CPU".into());
        }
        let release = retry("Resolving TorrServer release", || {
            self.github("YouROK/TorrServer", "/latest")
        })
        .ok_or("Failed to read the latest TorrServer release")?;
        select(&release, arch).ok_or_else(|| {
            format!("The latest TorrServer release has no verified build for {arch}")
        })
    }
    fn ts_download(&self, s: &Server, release: &Value) -> Outcome<Temp> {
        let length = release["size"]
            .as_u64()
            .ok_or("Invalid TorrServer asset size")?;
        if fs::create_dir_all(&s.dir).is_err()
            || !fs::symlink_metadata(&s.dir).is_ok_and(|m| m.is_dir())
            || fs::set_permissions(&s.dir, fs::Permissions::from_mode(0o755)).is_err()
        {
            return Err(format!("Failed to create {}", s.dir));
        }
        let need = length / 1024 + 2048;
        if let Some(free) = download::available(&s.dir).filter(|n| *n < need) {
            return Err(format!("Not enough free space on the router's storage to install TorrServer: {free} KiB available where {need} KiB is needed"));
        }
        let staged = Temp(format!("{}.prokop-new", s.bin));
        if !self.download(
            &release.s("url"),
            &staged.0,
            &release.s("name"),
            length,
            1,
            1,
        ) {
            return Err("Failed to download TorrServer".into());
        }
        if size(&staged.0) != length || !self.verified(&staged.0, &release.s("sha256")) {
            return Err(
                "Downloaded TorrServer does not match its published size and sha256".into(),
            );
        }
        fs::set_permissions(&staged.0, fs::Permissions::from_mode(0o755))
            .map_err(|_| "Failed to stage TorrServer on the router's storage")?;
        let mut reported = self.router.text(TS, &["binary-version", &staged.0], || {
            binary_version(&staged.0).unwrap_or_default()
        });
        if reported != release["version"] {
            if reported.is_empty() {
                reported = "no version".into()
            }
            return Err(format!("The downloaded TorrServer does not run on this router or reports another version ({reported})"));
        }
        Ok(staged)
    }
    fn ts_backup(&self, s: &Server, current: &str) -> Outcome<()> {
        self.stage("stop");
        info(&format!("Stopping TorrServer {current} for the update"));
        if !quiet(&s.init, &["stop"]) {
            return Err("Failed to stop TorrServer".into());
        }
        if fs::rename(&s.bin, old(&s.bin)).is_err()
            || fs::rename(&s.marker, old(&s.marker)).is_err()
        {
            if restore(s) {
                start(s);
            }
            return Err("Failed to keep the installed TorrServer aside for the update".into());
        }
        Ok(())
    }
    fn ts_settings(&mut self, fresh: bool) -> &'static str {
        if !fresh {
            return "";
        }
        let ok = self.apply_now(&["apply-recommended-now", "10"]);
        self.report.applied = Some(ok);
        if ok {
            info(APPLIED);
            ""
        } else {
            warn(APPLY_FAILED);
            "; the recommended settings were not applied"
        }
    }
    pub(super) fn torr_install(&mut self) -> Outcome {
        let s = Server::new();
        if !exists(&s.init) {
            return Err("TorrServer service is not available in this Prokop build".into());
        }
        let status = self.ts_status(&s)?;
        let installed = status.on("installed");
        let release = self.ts_release()?;
        let (current, v) = (status.s("version"), release.s("version"));
        self.report
            .versions(&current, &v, &release.s("release_url"));
        if self.op == "check_update" {
            if !installed {
                return Err(MISSING.into());
            }
            return self.checked(version_key(&current), version_key(&v));
        }
        if status.on("foreign") {
            return Err(FOREIGN.into());
        }
        if installed && s.managed(true).is_none() {
            return Err(format!("{HASH}; it was not replaced"));
        }
        if installed && current == v && status.on("running") {
            self.report.status = "latest".into();
            return Ok("Latest TorrServer is already installed".into());
        }
        let staged = self.ts_download(&s, &release)?;
        if installed {
            self.ts_backup(&s, &current)?
        }
        self.stage("install");
        if s.write_marker(&v, &release.s("sha256"), &staged.0).is_err()
            || fs::rename(&staged.0, &s.bin).is_err()
        {
            let restored = rollback(&s, installed);
            if installed && restored {
                start(&s);
            }
            let note = if !installed {
                ""
            } else if restored {
                "; the previous version was restored"
            } else {
                "; the previous version could not be restored"
            };
            return Err(format!("Failed to install TorrServer{note}"));
        }
        self.stage("start");
        let fresh = !installed && !database(&s);
        info(&format!("Starting TorrServer {v}"));
        if !ready(self.router, &s, &v) {
            self.stage("rollback");
            quiet(&s.init, &["stop"]);
            let restored = rollback(&s, installed);
            let back = if installed && restored {
                ready(self.router, &s, &current)
            } else {
                quiet(&s.init, &["disable"]);
                false
            };
            clear();
            let note = if !installed {
                " and was removed".into()
            } else if back {
                format!("; the previous version {current} runs again")
            } else {
                format!("; the previous version {current} could not be started again")
            };
            return Err(format!("TorrServer {v} did not start{note}"));
        }
        discard(&s);
        self.ts_follow();
        self.report.current = v;
        self.report.status = "latest".into();
        let op = if installed { "updated" } else { "installed" };
        let note = self.ts_settings(fresh);
        self.report
            .changed(format!("TorrServer has been {op}{note}"))
    }
}
