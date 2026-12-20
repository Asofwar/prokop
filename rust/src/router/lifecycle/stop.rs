use super::*;

const CONFLICT:&str="Refusing Prokop stop: sing-box process ownership is ambiguous; preserving the existing runtime";

fn stop_source<'a>(requested: &'a str, previous: Option<&str>) -> &'a str {
    if !matches!(requested, "package" | "component") {
        return "user";
    }
    if let Some(request) = previous {
        let origin = request.lines().find_map(|s| s.strip_prefix("by="));
        if origin.is_none() || origin == Some("user") {
            return "user";
        }
    }
    requested
}
fn restore_file(path: &str, content: Option<String>) {
    if let Some(data) = content {
        let _ = replace(Path::new(path), data.as_bytes(), 0o600);
    } else {
        remove_file(path)
    }
}

impl Lifecycle<'_> {
    fn stop_main(&mut self, explicit: bool) -> u8 {
        if self.ok(STATE, &["sing-box-process-conflict"]) {
            if !explicit {
                log("fatal", CONFLICT);
                return 2;
            }
            log("warn","Additional sing-box process detected; explicit Stop removes Prokop's interception and stops only the sing-box processes that Prokop owns")
        }
        if !self.stop_bootstrap() {
            if !explicit {
                log("fatal","Refusing Prokop stop: the temporary list sing-box did not stop; preserving the existing runtime");
                return 2;
            }
            log(
                "warn",
                "The temporary sing-box for the list download did not stop",
            )
        }
        log("info", "Stopping Prokop");
        self.ok(FAILOVER, &["stop-runtime"]);
        self.ok(PRIORITY, &["stop-runtime"]);
        self.ok(SUB, &["stop-deferred-bootstrap-worker"]);
        self.ok(UPDATES, &["stop-list-update"]);
        self.remove_cron(explicit);
        if !self.ok(UPDATES, &["runtime-list-cache-active"]) {
            let dir = Path::new(&self.vars["TMP_RULESET_FOLDER"]);
            if dir.file_name().is_some() && !dir.is_symlink() {
                for file in fs::read_dir(dir).into_iter().flatten().flatten() {
                    if file.file_type().is_ok_and(|t| t.is_file()) {
                        remove_file(file.path())
                    }
                }
            }
        }
        for module in [ZAPRET, ZAPRET2, BYEDPI] {
            self.ok(module, &["stop-runtime"]);
        }
        self.ok(NFT, &["remove-dpi-transition-guard", &self.table]);
        if quiet("nft", &["list", "table", "inet", &self.table]) {
            run("nft", &["delete", "table", "inet", &self.table]);
        }
        if native::Native::clear().is_err() {
            log(
                "warn",
                "Could not fully remove Native routes or DNS listeners",
            )
        }
        self.tx.native = None;
        self.ok(NFT, &["remove-tproxy-route-rule", &self.rt, &self.mark]);
        if explicit {
            self.call(STATE, &["stop-owned-sing-box-runtime", &self.pid_timeout])
        } else {
            self.stop_sb()
        }
    }
    pub(super) fn cleanup(&mut self) -> u8 {
        log(
            "info",
            "Cleaning up Prokop runtime after failed start/reload",
        );
        let stop = self.stop_main(false);
        let dns = self.call(DNS, &["failsafe-restore"]);
        self.ok(TRAFFIC, &["remove"]);
        self.stopped();
        let status = if stop == 0 { dns } else { stop };
        if status != 0 {
            log(
                "warn",
                "Failed to fully clean up Prokop runtime after start/reload failure",
            )
        }
        status
    }
    fn stop_impl(&mut self, explicit: bool) -> u8 {
        if !explicit && self.ok(STATE, &["sing-box-process-conflict"]) {
            log("fatal", CONFLICT);
            return 2;
        }
        let dns = self.apply_dns(false);
        let runtime = self.stop_main(explicit);
        if runtime == 2 {
            self.ok(DNS, &["failsafe-restore"]);
            return 1;
        }
        let status = if runtime == 0 { dns } else { runtime };
        self.ok(TRAFFIC, &["remove"]);
        self.stopped();
        if status != 0 {
            self.ok(DNS, &["failsafe-restore"]);
        }
        status
    }
    fn upgrading(&self) -> bool {
        if !exists(&self.marker) {
            return false;
        }
        if self.ok(
            STATE,
            &["managed-upgrade-marker-fresh", &self.marker, &self.max_age],
        ) {
            return true;
        }
        log(
            "info",
            "Removing a stale managed upgrade marker: no upgrade is in progress",
        );
        remove_file(&self.marker);
        false
    }
    pub(super) fn stop(&mut self) -> u8 {
        let request = env_or("PROKOP_STOP_SOURCE", "");
        let internal = request == "package"
            || (request == "component" && env_or("PROKOP_STOP_CLEANUP", "") != "1")
            || env_or("PROKOP_INTERNAL_SERVICE_STOP", "") == "1"
            || self.upgrading();
        if internal && self.ok(STATE, &["sing-box-process-conflict"]) {
            log("fatal", CONFLICT);
            return 2;
        }
        let previous = fs::read_to_string(stop_file()).ok();
        let start = fs::read_to_string(explicit_file()).ok();
        let source = stop_source(&request, previous.as_deref());
        let _ = replace(
            Path::new(&stop_file()),
            format!("{}\nby={source}\n", stamp()).as_bytes(),
            0o600,
        );
        if source == "user" {
            remove_file(explicit_file());
        }
        self.stop_refresh();
        self.capture_selectors();
        let leave = exists(legacy("/etc/init.d/forkop"))
            && legacy_active()
            && !quiet("nft", &["list", "table", "inet", &self.table]);
        let status = if leave {
            log("info","Prokop has no runtime to stop; the running Forkop and its DNS settings are left alone");
            0
        } else {
            self.stop_impl(!internal)
        };
        if status == 2 {
            restore_file(&stop_file(), previous);
            restore_file(&explicit_file(), start);
            return 2;
        }
        remove_file(pending());
        if status == 0 && !leave && !self.ok(NFT, &["restore-bridge-netfilter"]) {
            log("warn", "Could not restore the br_netfilter settings")
        }
        status
    }
    fn check_restart(&mut self) -> u8 {
        if !self.running() {
            return 0;
        }
        let status = self.validate();
        if status != 0 {
            log(
                "fatal",
                "Restart refused: the configuration is invalid; the running Prokop is kept",
            );
            return status;
        }
        let Ok(stage) = Temp::new() else {
            log("fatal","Restart refused: no temporary file for the configuration check; the running Prokop is kept");
            return 1;
        };
        let (status, _) = self.cap(
            SB,
            &[
                "prepare-config-stage",
                "0",
                "0",
                "1",
                "",
                &stage.0,
                "reusable",
            ],
        );
        if status != 0 {
            self.discard_stage(&stage.0);
            log("fatal","Restart refused: the new sing-box configuration did not pass its check; the running Prokop is kept");
            return status;
        }
        self.restart_stage = stage.keep();
        0
    }
    pub(super) fn restart(&mut self) -> u8 {
        if legacy_refused("restart") {
            return 1;
        }
        log("info", "Restarting Prokop");
        if self.ok(STATE, &["sing-box-process-conflict"]) {
            log("fatal","Refusing Prokop restart: sing-box process ownership is ambiguous; preserving the existing runtime");
            return 1;
        }
        let status = self.check_restart();
        if status != 0 {
            return status;
        }
        let selectors = self.capture_selectors();
        let status = self.stop_main(false);
        if status != 0 {
            self.discard_restart();
            if status != 2 {
                self.cleanup();
            }
            return status;
        }
        self.explicit_start();
        remove_file(stop_file());
        let status = self.start_impl();
        self.discard_restart();
        if status != 0 {
            self.cleanup();
            return status;
        }
        if self.stable_running() {
            self.restore_selectors(&selectors);
            return 0;
        }
        log(
            "fatal",
            "Restart verification failed after Prokop was started; stopping Prokop runtime",
        );
        self.cleanup();
        1
    }
    pub(super) fn restart_for_reload(&mut self) -> u8 {
        if legacy_refused("reload restart") {
            return 1;
        }
        let selectors = self.capture_selectors();
        log("info", "Reload requires a full Prokop runtime restart");
        let status = self.stop_main(false);
        if status != 0 {
            return status;
        }
        let status = self.start_impl();
        if status != 0 {
            self.cleanup();
            return status;
        }
        let status = self.stable_start();
        if status != 0 {
            log("fatal","Reload runtime restart verification failed after Prokop was started; rolling back DNS changes");
            self.cleanup();
            return status;
        }
        self.restore_selectors(&selectors);
        remove_file(&self.snapshot);
        0
    }
}
