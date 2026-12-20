use super::*;
use std::os::unix::fs::DirBuilderExt;

pub(in crate::router) fn worker_dir() -> PathBuf {
    runtime_file(
        "PROKOP_RULESET_REFRESH_WORKER_DIR",
        "ruleset-refresh-workers",
    )
    .into()
}
fn cron_markers() -> [String; 3] {
    [
        env_or("PROKOP_LIST_UPDATE_CRON_MARKER", "# prokop-list-update"),
        env_or(
            "PROKOP_SUBSCRIPTION_UPDATE_CRON_MARKER",
            "# prokop-subscription-update",
        ),
        env_or(
            "PROKOP_COMPONENT_UPDATE_CHECK_CRON_MARKER",
            "# prokop-component-update-check",
        ),
    ]
}
impl Lifecycle<'_> {
    pub(super) fn sync_cron(&self, action: &str, notify: &str) {
        self.cap("autotune/manager", &[action]);
        if self.get("notify_enabled", "0") == "1"
            || read(env_or("PROKOP_CRONTAB_FILE", "/etc/crontabs/root")).contains("# prokop-notify")
        {
            self.cap("notify/manager", &[notify]);
        }
    }
    pub(super) fn refresh_cron(&mut self, action: &str) -> u8 {
        let [list, sub, component] = cron_markers();
        let status = self.call(
            UPDATES,
            &[
                "refresh-cron-from-uci",
                self.c("PROKOP_BIN"),
                &list,
                &sub,
                &component,
            ],
        );
        self.sync_cron("cron-sync", "cron-sync");
        if matches!(status, 0 | 2) {
            return status;
        }
        self.cron_failed = true;
        log("error",&format!("Could not update Prokop's scheduled jobs in the crontab (exit status {status}); the {action} goes on, and the next reload or start updates them again"));
        self.ok(HEALTH, &["record", "cron_refresh", "failure"]);
        0
    }
    pub(super) fn keep_cron(&self, path: &str) {
        if self.cron_failed && !self.ok(STATE, &["mark-reload-state-cron-unapplied", path]) {
            log("warn",&format!("Could not record in {path} that the scheduled jobs were not updated; only the next start or a change of their settings updates them"))
        }
    }
    pub(super) fn remove_cron(&self, explicit: bool) {
        let [list, sub, component] = cron_markers();
        self.call(UPDATES, &["remove-cron-jobs", &list, &sub, &component]);
        self.sync_cron(
            "cron-remove",
            if explicit { "cron-remove" } else { "cron-hold" },
        );
    }
    pub(super) fn proxy(&self) -> String {
        if self.setting("download_lists_via_proxy", false) {
            format!(
                "{}:{}",
                self.c("SB_SERVICE_MIXED_INBOUND_ADDRESS"),
                self.c("SB_SERVICE_MIXED_INBOUND_PORT")
            )
        } else {
            String::new()
        }
    }
    pub(super) fn refresh_after_start(&self) {
        let dir = worker_dir();
        let _ = fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&dir);
        let record = dir.join(my_pid());
        let _ = process::Identity::record(&record, std::process::id());
        if !stop_requested() {
            match self.call(RULESET, &["refresh-if-due", &self.proxy()]) {
                0 if !stop_requested() => {
                    log("info", "Rule-set cache changed; reloading Prokop");
                    run(&service_init(), &["reload", "ruleset-cache"]);
                }
                0 | 1 => (),
                _ => log("warn", "Rule-set cache refresh failed"),
            }
        }
        remove_file(record)
    }
    // Also recognize pre-upgrade workers. The path of this installation,
    // role, PID and start time must all still agree when sending TERM.
    pub(super) fn stop_refresh(&self) {
        let root = &self.vars["PROKOP_LIB"];
        let mut stopped = false;
        for file in fs::read_dir(worker_dir()).into_iter().flatten().flatten() {
            let name = file.file_name();
            let name = name.to_string_lossy();
            if !process::valid_pid(&name) {
                continue;
            }
            if let Some(id) = process::Identity::load(file.path()).filter(|id| id.pid == name) {
                for (module, action) in [
                    (SERVICE, "refresh-rulesets-after-start"),
                    (RULESET, "refresh-and-reload"),
                    (RULESET, "refresh-if-due-and-reload"),
                ] {
                    let path = format!("{root}/{module}.uc");
                    if id.module(self.router, module, &path, action, false, true) {
                        stopped = true;
                        break;
                    }
                }
            }
            remove_file(file.path());
        }
        if stopped {
            log("info", "Stopped the rule-set refresh")
        }
    }
}
