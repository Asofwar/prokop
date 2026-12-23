use super::*;

pub(super) fn missing_config() -> bool {
    let config = env_or("PROKOP_CONFIG_PATH", "/etc/config/prokop");
    if !read(&config).trim().is_empty() {
        if fs::metadata(&config).is_ok_and(|m| m.permissions().mode() & 0o077 != 0)
            && fs::set_permissions(config, fs::Permissions::from_mode(0o600)).is_err()
        {
            eprintln!("Unable to make the Prokop configuration readable by root only.")
        }
        return true;
    }
    let defaults = read(env_or(
        "PROKOP_DEFAULT_CONFIG_PATH",
        "/usr/share/prokop/defaults/prokop",
    ));
    if defaults.trim().is_empty() {
        eprintln!(
            "Unable to restore missing Prokop configuration: packaged defaults are unavailable."
        );
        return false;
    }
    let path = Path::new(&config);
    let target = if path.is_symlink() {
        path.canonicalize().unwrap_or_else(|_| path.into())
    } else {
        path.into()
    };
    if replace(&target, defaults.as_bytes(), 0o600).is_err() {
        eprintln!("Unable to restore missing Prokop configuration.");
        return false;
    }
    true
}
fn wait_for_exit() -> bool {
    let dir = env_or("PROKOP_PROC_DIR", "/proc");
    let max = number_env("PROKOP_UPGRADE_SING_BOX_WAIT_SECONDS", 15);
    for i in 0..=max {
        let running = fs::read_dir(&dir).into_iter().flatten().flatten().any(|e| {
            e.file_name().to_str().is_some_and(process::valid_pid)
                && fs::read_link(e.path().join("exe")).is_ok_and(|p| sing_box(&p.to_string_lossy()))
        });
        if !running {
            return true;
        }
        if i < max {
            pause()
        }
    }
    false
}
impl Package<'_> {
    fn helpers(&self) {
        if exists(&self.direct) {
            let on = self.setting("torrserver_direct_enabled").trim() == "1";
            let mut old = false;
            for name in ["S100prokop-torrserver-direct", "K9prokop-torrserver-direct"] {
                old |= fs::remove_file(self.rc.join(name)).is_ok()
            }
            if on && old {
                quiet(&self.direct, &["enable"]);
            }
            if on && quiet(&self.direct, &["enabled"]) {
                quiet(&self.direct, &["restart"]);
            }
        }
        if exists(&self.torr) && quiet(&self.torr, &["enabled"]) {
            quiet(&self.torr, &["start"]);
        }
        let failsafe = env_or(
            "PROKOP_DNS_FAILSAFE_INIT",
            "/etc/init.d/prokop-dns-failsafe",
        );
        if exists(&failsafe) && !quiet(&failsafe, &["enabled"]) {
            quiet(&failsafe, &["enable"]);
        }
        if self.rc.join("S99prokop").symlink_metadata().is_ok() {
            let _ = symlink("../init.d/prokop", self.rc.join("K01prokop"));
        }
        if exists(&self.watch) {
            if !quiet(&self.watch, &["enabled"]) {
                quiet(&self.watch, &["enable"]);
            }
            quiet(&self.watch, &["restart"]);
        }
    }
    fn own_stop(&self) -> Result<(i32, String)> {
        let Some(mut cmd) = self.router.fixture(INITD, &["own-stop-request"]) else {
            return Ok(
                initd::own_stop().map_or((3, String::new()), |value| (0, value.trim().to_owned()))
            );
        };
        let response = cmd.output()?;
        let status = response.status.code().unwrap_or(1);
        Ok((
            status,
            if status == 0 {
                String::from_utf8_lossy(&response.stdout).trim().to_owned()
            } else {
                String::new()
            },
        ))
    }
    pub(super) fn postinst(&self) -> Result<bool> {
        let cache = env_or(
            "PROKOP_COMPONENT_UPDATE_CHECK_CACHE_DIR",
            "/var/run/prokop/component-update-checks",
        );
        for file in fs::read_dir(cache).into_iter().flatten().flatten() {
            if !file.file_name().as_encoded_bytes().starts_with(b".") {
                remove_file(file.path())
            }
        }
        remove_file(env_or(
            "PROKOP_COMPONENT_UPDATE_CHECK_STATE_FILE",
            "/var/run/prokop/component-update-check.timestamp",
        ));
        self.legacy_cleanup();
        self.call(&self.kill, &["postinst"]);
        if !self.call("components/action", &["reconcile-zapret-manager-launchers"]) {
            eprintln!(
                "Unable to update the Zapret-Manager launchers for the current mirror setting."
            )
        }
        if !missing_config() {
            return Ok(false);
        }
        let mut cursor = self.router.cursor()?;
        if !cursor.load(&uci::package())
            || !cursor.exists(&format!("{}.settings", uci::package()))?
        {
            eprintln!("Prokop configuration is invalid or unavailable to UCI.");
            return Ok(false);
        }
        drop(cursor);
        self.helpers();
        if !exists(&self.upgrade) {
            self.call(INITD, &["mark-explicit-start", "if-running"]);
            return Ok(true);
        }
        let (status, after) = self.own_stop()?;
        if status == 3 {
            remove_file(&self.upgrade);
            report("info", USER_STOP);
            return Ok(true);
        }
        if !self.call("config/migration", &["migrated"]) {
            remove_file(&self.upgrade);
            self.call(
                "diagnostics/health",
                &["record", "start", "failure", "automatic"],
            );
            report("error","Prokop was not started after the package upgrade: its configuration is not migrated to this release (the migration could not be saved); start it once the configuration can be saved, or install the package again");
            return Ok(false);
        }
        self.call(INITD, &["mark-explicit-start"]);
        if !wait_for_exit() {
            eprintln!("Timed out waiting for the previous Prokop sing-box runtime to exit; startup was not attempted.");
            return Ok(false);
        }
        remove_file(&self.upgrade);
        let start = self
            .router
            .module(
                INITD,
                &[
                    "start-and-wait",
                    "start",
                    "",
                    &env_or("PROKOP_POSTINST_START_WAIT_SECONDS", "60"),
                ],
            )
            .env("PROKOP_SERVICE_INIT", &self.init)
            .env("PROKOP_START_AFTER_STOP", after)
            .output()?;
        if !start.status.success() {
            if self.own_stop()?.0 == 3 {
                report("info", USER_STOP)
            } else if String::from_utf8_lossy(&start.stdout)
                .lines()
                .any(|s| s == "pending")
            {
                eprintln!("Prokop is still starting after the package upgrade; see the Prokop log for its outcome.")
            } else {
                eprintln!("Prokop did not start after the package upgrade; see the Prokop log.")
            }
        }
        Ok(true)
    }
}
