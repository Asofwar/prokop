//! Prepare everything before switching. Stop requests are checked at the
//! boundaries that could otherwise bring a worker or forwarding back up.
use super::*;
use network::remove_backup;

struct Stage {
    config: Temp,
    backup: String,
}

impl Plan {
    fn pending_lists(&self) -> bool {
        self.lists && self.changed[9]
    }
    fn actions(&self) -> String {
        [
            (self.sing_box, "sing-box"),
            (self.nft, "nftables"),
            (self.zapret, "Zapret"),
            (self.zapret2, "Zapret2"),
            (self.byedpi, "ByeDPI"),
            (self.restore || self.configure, "dnsmasq"),
            (self.cron, "scheduled jobs"),
            (self.lists, "remote lists"),
        ]
        .into_iter()
        .filter_map(|(enabled, name)| enabled.then_some(name))
        .collect::<Vec<_>>()
        .join(", ")
    }
}
impl Lifecycle<'_> {
    pub(super) fn reload_reason_fixture(&self, reason: &str, current: &str) {
        println!(
            "{}",
            if exists(list_reload()) && matches!(current, "" | "1") {
                "list-content"
            } else {
                reason
            }
        )
    }
    pub(super) fn reload_tracked(&mut self, reason: &str) -> u8 {
        let stopped = stop_requested();
        if (stopped || !exists(explicit_file())) && !self.running() {
            let why = if stopped {
                "Prokop was stopped; only a start brings its runtime back"
            } else {
                "Prokop was not started since boot; only a start starts it"
            };
            log("info", &format!("Reload '{reason}' skipped: {why}"));
            self.ok(KS, &["follow-stopped-config", reason, "reload-lock-held"]);
            return 0;
        }
        let job = if env_or("PROKOP_UI_ACTION_TRACKED", "0") == "1" {
            String::new()
        } else {
            ui::job_result(
                self.router,
                &["service-action-begin-if-idle", "reload", "runtime_reload"],
            )
        };
        if !job.is_empty() {
            self.ok(UI, &["service-action-update-pid", &job, &my_pid()]);
        }
        let status = self.reload(reason);
        if !self.tx.abandoned {
            self.ok(
                HEALTH,
                &[
                    "record",
                    "reload",
                    if status == 0 { "success" } else { "failure" },
                ],
            );
        }
        if !job.is_empty() {
            self.ok(
                UI,
                &[
                    "service-action-finish-after-command",
                    "reload",
                    &job,
                    &status.to_string(),
                ],
            );
        }
        status
    }
    fn write_snapshot(&self) -> u8 {
        self.call(
            STATE,
            &[
                "write-captured-reload-state",
                &self.state,
                &self.snapshot,
                &self.format,
                &self.vars["PROKOP_RULE_CONDITION_CACHE_DIR"],
                "1",
                "1",
            ],
        )
    }
    fn capture_state(&self) -> u8 {
        self.call(
            STATE,
            &["capture-reload-state", &self.snapshot, &self.format],
        )
    }
    fn plan(&self, current: &str, force: bool) -> Result<Plan> {
        let context = [
            force,
            self.ok(DNS, &["has-managed-state"]),
            self.ok(STATE, &["has-list-update-sources"]),
            self.ok(STATE, &["has-nft-list-update-sources"]),
            env_or("PROKOP_RUNTIME_CACHE_INVALIDATED", "0") == "1"
                || self.ok(
                    SUB,
                    &[
                        "runtime-cache-needs-rebuild",
                        &self.vars["PROKOP_SECTION_CACHE_DIR"],
                    ],
                ),
        ];
        let mut args = vec!["plan-state-files", self.state.as_str(), current];
        args.extend(context.map(bit));
        if self.router.fixture("service/reload", &args).is_none() {
            return Plan::files(&self.state, current, context);
        }
        let (status, result) = self.cap("service/reload", &args);
        if status != 0 {
            return Err(Failure(status, String::new()));
        }
        Ok(Plan::parse(&result))
    }
    fn reload(&mut self, mut reason: &str) -> u8 {
        if reason != "list-content" && exists(list_reload()) {
            if self.ok(UPDATES, &["runtime-list-cache-active"])
                || self.ok(UPDATES, &["list-cache-valid"])
            {
                reason = "list-content";
                log("info","A committed list generation is pending runtime apply; performing a local list-content reload")
            } else {
                log("info","A list generation is pending runtime apply, but the list sources changed since; the reload prepares the current sources")
            }
        }
        let guard = quiet(
            "nft",
            &["list", "table", "inet", &format!("{}DpiGuard", self.table)],
        ) || quiet(
            "nft",
            &[
                "list",
                "chain",
                "inet",
                &self.table,
                "prokop_transition_guard",
            ],
        );
        if guard {
            if self.running() {
                log("fatal",&format!("Reload '{reason}' refused: a failed transition kept the fail-closed guard (runtime_guard_active); restart Prokop to recover"));
                return 1;
            }
            log("info",&format!("Reload '{reason}': the runtime is incomplete and a failed transition kept its fail-closed guard; the runtime restart removes the guard"))
        }
        self.ensure_secret();
        let initial = fingerprint();
        self.rule_cache = reason != "on_config_change";
        log("info", "Reloading Prokop");
        self.ok("config/snapshots", &["create", "automatic"]);
        let status = self.validate();
        if status != 0 {
            return status;
        }
        let status = self.call(SUB, &["ensure-runtime-dirs"]);
        if status != 0 {
            return status;
        }
        if self.ok(STATE, &["sing-box-process-conflict"]) {
            log("fatal","Reload refused: multiple or non-procd sing-box processes were detected; preserving the existing runtime");
            return 1;
        }
        if guard || !self.running() {
            log(
                "info",
                "Runtime state is incomplete; restarting Prokop runtime",
            );
            let status = self.restart_for_reload();
            return self.finish_status(status, &initial);
        }
        remove_file(&self.snapshot);
        let status = self.capture_state();
        if status != 0 {
            return status;
        }
        let Ok(current) = Temp::new() else {
            return self.abort(1, false);
        };
        let status = self.call(
            STATE,
            &[
                "write-captured-reload-state",
                &current.0,
                &self.snapshot,
                &self.format,
                "",
                "0",
                "0",
            ],
        );
        if status != 0 {
            return self.abort(status, false);
        }
        let result = self.plan(&current.0, self.rule_cache);
        drop(current);
        let mut plan = match result {
            Ok(plan) => plan,
            Err(Failure(2, _)) => {
                log(
                    "info",
                    "Reload state is unavailable; restarting Prokop runtime",
                );
                let status = self.restart_for_reload();
                return self.finish_status(status, &initial);
            }
            Err(Failure(status, _)) => return self.abort(status, false),
        };
        if reason == "list-content" {
            plan.work = true;
            plan.nft = true;
            plan.lists = false;
            plan.changed[9] = false
        }
        let _ = replace(
            Path::new(&trigger_file()),
            format!("{}\n", bit(plan.changed[0])).as_bytes(),
            0o600,
        );
        if !plan.work {
            let status = self.write_snapshot();
            if status == 0 {
                log(
                    "info",
                    "Reload skipped: runtime-relevant configuration is unchanged",
                );
                self.sync_ks("reload", true);
                self.sync_cron("cron-sync", "cron-sync");
            }
            return self.finish_status(status, &initial);
        }
        let actions = plan.actions();
        if !actions.is_empty() {
            log("info", &format!("Applying reload changes: {actions}"))
        }
        self.apply_plan(&plan, reason, &initial)
    }
    fn prepare_sb(&mut self) -> std::result::Result<Stage, u8> {
        self.ok(FAILOVER, &["stop-runtime"]);
        self.ok(PRIORITY, &["stop-runtime"]);
        self.tx.paused = true;
        let status = self.call(SB, &["configure-service"]);
        if status != 0 {
            return Err(status);
        }
        let config = Temp::new().map_err(|_| 1u8)?;
        let backup = Temp::new().map_err(|_| 1u8)?;
        // commit-config-stage creates the backup. Its existence is the
        // evidence that the old configuration was actually replaced.
        let backup = backup.keep();
        remove_file(&backup);
        let status = self.prepare_stage(&config.0);
        if status != 0 {
            self.discard_stage(&config.0);
            return Err(status);
        }
        Ok(Stage { config, backup })
    }
    fn prepare_nft(&mut self, restore_lists: bool, validate: bool) -> u8 {
        log("info", "Rebuilding nftables rules");
        if !self.begin_nft() {
            return 1;
        }
        let status = self.rebuild();
        if status != 0 {
            return status;
        }
        if restore_lists {
            let status = self.call(UPDATES, &["apply-list-cache"]);
            if status != 0 {
                log("fatal","Active list generation could not be restored after nft rebuild. Aborted to preserve fail-safe policy.");
                return status;
            }
        }
        let status = self.populate_sets();
        if status != 0 {
            return status;
        }
        if validate && !self.validate_nft() {
            log(
                "fatal",
                "Candidate nftables policy failed validation; active policy was left unchanged",
            );
            return 1;
        }
        0
    }

    fn switch_sb(&mut self, stage: &Stage) -> u8 {
        if self.stop_sb() != 0
            || !self.ok(SB, &["commit-config-stage", &stage.config.0, &stage.backup])
        {
            return 1;
        }
        if self.yield_stop("sing-box") {
            return 1;
        }
        let status = self.call(
            STATE,
            &["start-managed-sing-box-runtime", &self.pid_timeout],
        );
        if status != 0 {
            return status;
        }
        let status = self.wait_sb();
        if status != 0 {
            log("fatal","Reload verification failed after sing-box was reloaded; restoring the previous coherent runtime");
            return status;
        }
        for (module, name, error) in [
            (
                PRIORITY,
                "Priority",
                "Failed to start Priority runtime after sing-box reload",
            ),
            (
                FAILOVER,
                "DNS failover",
                "Failed to restart DNS failover runtime after sing-box reload",
            ),
        ] {
            if self.yield_stop(name) {
                return 1;
            }
            let status = self.call(module, &["start-runtime"]);
            if status != 0 {
                log("fatal", error);
                return status;
            }
        }
        self.tx.paused = false;
        0
    }
    fn switch_network(&mut self, guarded: bool) -> u8 {
        if self.yield_stop("the DPI providers and the nft table") {
            return 1;
        }
        let status = self.switch_dpi();
        if status != 0 {
            return status;
        }
        if self.tx.candidate.is_some() && !self.commit_nft(guarded) {
            if !guarded {
                log("fatal","Candidate nftables policy failed validation or apply; restoring the previous DPI runtime")
            }
            return 1;
        }
        self.tx.nft_committed = !self.tx.nft_backup.is_empty();
        if (guarded && !self.drop_guard()) || !self.remove_dpi_guard() {
            return 1;
        }
        0
    }
    fn apply_plan(&mut self, plan: &Plan, reason: &str, initial: &str) -> u8 {
        if !self.snapshot_dpi(plan) {
            return self.abort(1, false);
        }
        let deferred = plan.pending_lists();
        let staged = if plan.sing_box && !deferred {
            match self.prepare_sb() {
                Ok(stage) => Some(stage),
                Err(code) => return self.abort(code, false),
            }
        } else {
            None
        };
        let rebuild = plan.nft && !deferred;
        if rebuild {
            let status = self.prepare_nft(
                plan.lists || reason == "list-content",
                staged.is_some() || !self.tx.dpi_dir.is_empty(),
            );
            if status != 0 {
                self.tx.candidate = None;
                if let Some(stage) = staged {
                    self.discard_stage(&stage.config.0)
                }
                return self.abort(status, false);
            }
        }
        let changed = rebuild || staged.is_some();
        if let Some(stage) = staged {
            let path = &stage.config.0;
            let backup = &stage.backup;
            if !self.guard() {
                return self.abort_guarded(1, path, backup, false);
            }
            let mut status = self.switch_sb(&stage);
            if status == 0 {
                status = self.switch_network(true)
            }
            if self.tx.abandoned {
                return self.abandon(path, backup);
            }
            if status != 0 {
                return self.abort_guarded(status, path, backup, true);
            }
            if self.tx.dpi_dir.is_empty() {
                remove_backup(backup)
            } else {
                self.tx.sb_backup = stage.backup;
            }
        } else {
            let status = self.switch_network(false);
            if self.tx.abandoned {
                return self.abandon("", "");
            }
            if status != 0 {
                self.tx.candidate = None;
                return self.abort(status, false);
            }
            if plan.sing_box && deferred {
                let _ = checked_file(list_reload(), "1\n");
            }
        }
        if self.yield_stop("dnsmasq and the scheduled jobs") {
            return self.abandon("", "");
        }
        if plan.configure || plan.restore {
            self.remember_dns();
            let action = if plan.configure {
                "configure"
            } else {
                "restore"
            };
            let status = self.call(DNS, &[action, "force"]);
            if status != 0 {
                return self.abort(status, false);
            }
            self.capture_state();
        }
        if plan.cron {
            let status = self.refresh_cron("reload");
            if status != 0 {
                return self.abort(status, false);
            }
        } else {
            self.sync_cron("cron-sync", "cron-sync")
        }
        let status = self.finish_status(self.write_snapshot(), initial);
        if status != 0 {
            return self.abort(status, changed);
        }
        self.keep_cron(&self.state);
        remove_backup(&self.tx.sb_backup);
        self.discard_dpi();
        self.tx.dns_undo = Default::default();
        self.finish_native(true);
        self.after_reload(plan, reason);
        0
    }
    // Launch writers only after the snapshot is committed. Otherwise our
    // own list materialization looks like a concurrent user edit.
    fn after_reload(&self, plan: &Plan, reason: &str) {
        if plan.pending_lists() {
            let _ = checked_file(lists_pending(), "reload\n");
        } else if plan.nft {
            remove_file(lists_pending())
        }
        self.sync_ks(format!("reload {reason}").trim_end(), !plan.pending_lists());
        if reason == "list-content" {
            remove_file(list_reload())
        }
        if stop_requested() {
            return;
        }
        if plan.pending_lists() {
            let _ = checked_file(refresh_file(), "force\n");
            self.background(UPDATES, &["list-update"]);
        } else if plan.changed[9] {
            self.ok(UPDATES, &["invalidate-list-cache"]);
            self.background(RULESET, &["refresh-and-reload", &self.proxy()]);
        }
    }
}
