//! A stop requested from LuCI wins over a successful change or rollback.
use super::*;

const REFUSED:&str="Prokop was not restarted: another sing-box process makes the ownership of its runtime ambiguous";
pub(super) const STOP_REFUSED:&str="Prokop was not stopped: another sing-box process makes the ownership of its runtime ambiguous; the current sing-box variant was kept";
pub(super) fn after_stop() -> Option<String> {
    let Ok(request) = fs::read_to_string(stop_file()) else {
        return Some(String::new());
    };
    let source = request.lines().find_map(|s| s.strip_prefix("by="))?;
    (source != "user").then(|| request.lines().next().unwrap_or_default().to_owned())
}

pub(super) fn disable(router: &Router) {
    let _ = singbox::service::disable(router, false);
}

impl Action<'_> {
    pub(super) fn running_now(&self) -> bool {
        let bin = binary();
        if !exists(&bin) {
            return false;
        }
        let file = Temp(self.file("prokop-status"));
        let Ok(out) = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&file.0)
        else {
            return false;
        };
        let mut cmd = command(&bin, &["get_status"]);
        let code = download::watch(
            cmd.stdin(Stdio::null()).stdout(out).stderr(Stdio::null()),
            6,
            || {},
        );
        code == 0
            && (read_json(&file.0)["running"] == 1
                || read(&file.0)
                    .split_whitespace()
                    .collect::<String>()
                    .contains("\"running\":1"))
    }
    pub(super) fn capture_before_upgrade(&mut self) {
        if !self.running && exists(binary()) {
            self.running = self.running_now() || self.ok(INITD, &["deferred-start-pending"]);
        }
        if self.ok(STATE, &["write-managed-upgrade-sing-box-marker", &marker()]) {
            self.marked = true;
            // During cold startup there is a short window between the real
            // tproxy policy becoming active and get_status's minimum age.
            // Only treat a proven, owned sing-box with a live policy as ours.
            if !self.running {
                self.running = self.ok(
                    STATE,
                    &[
                        "prokop-running",
                        &self.constants.s("RT_TABLE_NAME"),
                        &self.constants.s("NFT_TABLE_NAME"),
                        &self.constants.s("NFT_FAKEIP_MARK"),
                    ],
                );
            }
            info("Recorded managed sing-box provenance for package upgrade");
        }
    }
    pub(super) fn clear_marker(&mut self) {
        if self.marked {
            remove_file(marker());
            self.marked = false;
        }
    }
    pub(super) fn start_wait(&self, op: &str, token: &str) -> bool {
        let mut cmd = self.cmd(INITD, &["start-and-wait", op]);
        // The 2.x package set has no prokop-core. A downgrade launched from
        // the installed binary has just unlinked itself. Use its open inode
        // for the final wait only. During a 3.x switch prefer the new file.
        if cmd.get_program() == "/usr/libexec/prokop-core"
            && !Path::new(cmd.get_program()).exists()
            && env::current_exe()
                .is_ok_and(|p| p == Path::new("/usr/libexec/prokop-core (deleted)"))
        {
            let mut running = Command::new("/proc/self/exe");
            running.args(cmd.get_args());
            cmd = running;
        }
        if !token.is_empty() {
            cmd.env("PROKOP_START_AFTER_STOP", token);
        }
        silent(&mut cmd)
    }
    fn stop_cmd(&self, cleanup: bool) -> Command {
        let mut cmd = command(&service_init(), &["stop"]);
        cmd.env("PROKOP_STOP_SOURCE", "component");
        if cleanup {
            cmd.env("PROKOP_STOP_CLEANUP", "1");
        }
        cmd
    }
    fn restart_wait(&self) -> u8 {
        let status = execute(
            self.stop_cmd(self.stopped)
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        );
        match status {
            0 => u8::from(!after_stop().is_some_and(|token| self.start_wait("start", &token))),
            2 => 2,
            _ => 1,
        }
    }
    pub(super) fn refused_text(&self) -> String {
        if self.refused {
            format!("{REFUSED}; the change applies at its next start")
        } else {
            "Prokop did not start again".into()
        }
    }
    pub(super) fn restart_failed(&mut self) {
        if !exists(service_init()) {
            return;
        }
        if self.stopped {
            let Some(token) = after_stop() else {
                info("Prokop was stopped by the user during the sing-box component change; it is not started again");
                return;
            };
            info("Restarting Prokop after failed sing-box component change");
            if !self.start_wait("start", &token)
                && after_stop().is_some()
                && self.restart_wait() != 0
                && after_stop().is_some()
            {
                error("Prokop did not start again after the failed sing-box component change");
            }
        }
        if self.upgrading && !self.running_now() {
            let Some(token) = after_stop() else {
                info("Prokop was stopped by the user during the upgrade; it is not started again");
                return;
            };
            self.clear_marker();
            info("Starting Prokop again after the failed Prokop upgrade");
            if !self.start_wait("start", &token) && after_stop().is_some() {
                error("Prokop did not start again after the failed Prokop upgrade");
            }
        }
    }
    pub(super) fn restart(&mut self) -> bool {
        if !exists(service_init()) {
            return true;
        }
        if !self.running || after_stop().is_none() {
            info(if !self.running {
                "Prokop was not running before component change; restart skipped"
            } else {
                "Prokop was stopped by the user during the component change; it is not started again"
            });
            disable(self.router);
            return true;
        }
        self.stage("restart");
        info("Restarting Prokop after successful component change");
        match self.restart_wait() {
            0 => true,
            _ if after_stop().is_none() => {
                info(
                    "Prokop was stopped by the user during its restart after the component change",
                );
                disable(self.router);
                true
            }
            2 => {
                self.refused = true;
                warn(REFUSED);
                false
            }
            _ => {
                error("Prokop did not start again after the component change");
                false
            }
        }
    }
    pub(super) fn stop_core(&mut self) -> Outcome<()> {
        if self.stopped {
            return Ok(());
        }
        self.stage("stop");
        if self.running
            && exists(service_init())
            && self.status(
                "Stopping Prokop before sing-box package change",
                &mut self.stop_cmd(false),
            ) == 2
        {
            return Err(STOP_REFUSED.into());
        }
        self.stopped = true;
        if self.running && exists(binary()) {
            quiet(&binary(), &["restore_dnsmasq"]);
        }
        disable(self.router);
        Ok(())
    }
    pub(super) fn wait_core(&self) -> bool {
        if !self.running {
            return true;
        }
        self.stage("check");
        if !exists(binary()) {
            return false;
        }
        for _ in 0..45 {
            if after_stop().is_none() {
                return true;
            }
            if self.running_now() {
                sleep_seconds(8);
                if self.running_now() {
                    return true;
                }
            }
            sleep_seconds(4);
        }
        false
    }
}
