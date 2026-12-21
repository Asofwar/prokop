//! Rollback keeps the traffic guards in place until every participant
//! is ready. The snapshot is evidence for recovery if any step fails.
use super::*;
use network::remove_backup;

#[derive(Clone, Copy)]
struct Provider {
    module: &'static str,
    name: &'static str,
    label: &'static str,
}
fn providers(plan: &Plan) -> Vec<Provider> {
    [
        (plan.zapret, ZAPRET, "zapret", "Zapret"),
        (plan.zapret2, ZAPRET2, "zapret2", "Zapret2"),
        (plan.byedpi, BYEDPI, "byedpi", "ByeDPI"),
    ]
    .into_iter()
    .filter(|p| p.0)
    .map(|(_, module, name, label)| Provider {
        module,
        name,
        label,
    })
    .collect()
}

impl Lifecycle<'_> {
    pub(super) fn discard_dpi(&mut self) {
        remove_tree(std::mem::take(&mut self.tx.dpi_dir));
        self.tx.dpi_switched = false;
        self.tx.dpi_plan = Plan::default();
        self.tx.nft_backup.clear();
        self.tx.nft_committed = false;
        self.tx.sb_backup.clear();
    }
    fn table_backup(&self) -> Result<()> {
        let mut file = OpenOptions::new()
            .mode(0o600)
            .write(true)
            .create_new(true)
            .open(&self.tx.nft_backup)?;
        writeln!(file, "delete table inet {}", self.table)?;
        // Stream the previous table straight into the validated rollback
        // batch. Large nft sets need neither a second file nor a RAM copy.
        require(
            execute(command("nft", &["list", "table", "inet", &self.table]).stdout(file)) == 0,
        )?;
        require(self.ok(NFT, &["nft-validate-candidate-batch", &self.tx.nft_backup]))
    }
    fn provider_path(&self, p: Provider) -> String {
        format!("{}/{}.json", self.tx.dpi_dir, p.name)
    }
    pub(super) fn snapshot_dpi(&mut self, plan: &Plan) -> bool {
        let active = providers(plan);
        if active.is_empty() {
            return true;
        }
        self.tx.dpi_dir = output("mktemp", &["-d"]).trim().to_owned();
        if self.tx.dpi_dir.is_empty() {
            return false;
        }
        self.tx.dpi_plan = plan.clone();
        for p in active {
            if !self.ok(p.module, &["snapshot-runtime", &self.provider_path(p)]) {
                log("fatal",&format!("Could not snapshot the previous {} runtime; preserving the live DPI processes",p.name));
                self.discard_dpi();
                return false;
            }
        }
        if plan.nft && !(plan.changed[9] && plan.lists) {
            self.tx.nft_backup = format!("{}/nft.rollback", self.tx.dpi_dir);
            if self.table_backup().is_err() {
                log("fatal","Could not prepare an atomic rollback of the previous nft table; preserving the live DPI processes");
                self.discard_dpi();
                return false;
            }
        }
        true
    }
    fn restore_dpi(&mut self) -> bool {
        if !self.tx.dpi_switched {
            return true;
        }
        let active = providers(&self.tx.dpi_plan);
        for &p in &active {
            if !self.ok(p.module, &["preflight-runtime", &self.provider_path(p)]) {
                log("fatal",&format!("Previous {} runtime cannot be restored; preserving the current runtime under the DPI guard",p.name));
                return false;
            }
        }
        if self.yield_stop("the DPI rollback") {
            return false;
        }
        if self.tx.nft_committed
            && !self.tx.nft_backup.is_empty()
            && !run("nft", &["-f", &self.tx.nft_backup])
        {
            log(
                "fatal",
                "Failed to restore the previous nft table during DPI rollback",
            );
            return false;
        }
        for p in &active {
            if !self.ok(p.module, &["stop-owned-runtime"]) {
                log(
                    "fatal",
                    &format!(
                        "Could not safely stop the current {} runtime; old runtime was not started",
                        p.name
                    ),
                );
                return false;
            }
        }
        for (i, &p) in active.iter().enumerate() {
            if !self.ok(p.module, &["restore-runtime", &self.provider_path(p)]) {
                log(
                    "fatal",
                    &format!("Failed to restore the previous {} runtime", p.name),
                );
                for prev in &active[..i] {
                    if !self.ok(prev.module, &["stop-owned-runtime"]) {
                        log(
                            "fatal",
                            &format!(
                                "Could not clean up partially restored {} runtime",
                                prev.name
                            ),
                        )
                    }
                }
                return false;
            }
        }
        true
    }
    pub(super) fn switch_dpi(&mut self) -> u8 {
        if self.tx.dpi_dir.is_empty() {
            return 0;
        }
        if !self.ok(NFT, &["install-dpi-transition-guard", &self.table]) {
            log("fatal","Could not install the fail-closed DPI transition guard; preserving the previous runtime");
            return 1;
        }
        self.tx.dpi_guard = true;
        self.tx.dpi_switched = true;
        for p in providers(&self.tx.dpi_plan) {
            let status = self.call(p.module, &["stop-runtime"]);
            if status != 0 {
                return status;
            }
            let status = self.call(p.module, &["start-runtime"]);
            if status != 0 {
                log(
                    "fatal",
                    &format!("Failed to start {} runtime during reload", p.label),
                );
                return status;
            }
        }
        0
    }
    pub(super) fn remove_dpi_guard(&mut self) -> bool {
        if self.tx.dpi_guard && !self.ok(NFT, &["remove-dpi-transition-guard", &self.table]) {
            return false;
        }
        self.tx.dpi_guard = false;
        true
    }
    pub(super) fn abandon(&mut self, stage: &str, backup: &str) -> u8 {
        self.tx.candidate = None;
        self.discard_stage(stage);
        remove_backup(backup);
        remove_backup(&self.tx.sb_backup);
        self.discard_dpi();
        self.tx.dns_undo = Default::default();
        remove_file(&self.snapshot);
        self.tx.dpi_guard = false;
        self.stop_sb();
        0
    }
    fn resume_workers(&mut self) {
        if !std::mem::take(&mut self.tx.paused) {
            return;
        }
        if self.tx.committing {
            log("warn","Priority and DNS failover stay stopped: the failed reload had already replaced the sing-box config; the next successful reload or restart starts them");
            return;
        }
        if self.sb_pid().is_empty() {
            log("warn","Priority and DNS failover stay stopped: sing-box is not running after the failed reload");
            return;
        }
        if !self.ok(PRIORITY, &["start-runtime"]) {
            log(
                "warn",
                "Could not restart the Priority runtime after a failed reload",
            )
        }
        if !self.ok(FAILOVER, &["start-runtime"]) {
            log(
                "warn",
                "Could not restart the DNS failover runtime after a failed reload",
            )
        }
    }
    fn rollback_failure(&self, status: u8, message: &str) -> u8 {
        log("fatal", message);
        remove_file(&self.snapshot);
        status.max(1)
    }
    pub(super) fn guard(&self) -> bool {
        self.ok(NFT, &["install-transition-guard", &self.table, &self.mark])
    }
    pub(super) fn abort(&mut self, status: u8, runtime_changed: bool) -> u8 {
        if self.yield_stop("its rollback") {
            return self.abandon("", "");
        }
        let status = status.max(1);
        if self.tx.dpi_switched && !self.tx.dpi_guard {
            if !self.ok(NFT, &["install-dpi-transition-guard", &self.table]) {
                return self.rollback_failure(status,"Could not re-install the DPI guard for post-commit rollback; keeping the current runtime");
            }
            self.tx.dpi_guard = true
        }
        self.finish_native(false);
        if !self.undo_dns() {
            if self.tx.dpi_switched {
                return self.rollback_failure(status,&format!("Could not restore the previous dnsmasq configuration; preserving the DPI guard and rollback snapshot {}",self.tx.dpi_dir));
            }
            log("fatal","Could not restore the previous dnsmasq configuration; stopping the partial runtime");
            remove_backup(&self.tx.sb_backup);
            self.discard_dpi();
            self.cleanup();
            remove_file(&self.snapshot);
            return status;
        }
        if !self.tx.sb_backup.is_empty()
            && (!self.guard() || !self.restore_sb(&self.tx.sb_backup.clone(), false))
        {
            if self.tx.abandoned {
                return self.abandon("", "");
            }
            return self.rollback_failure(
                status,
                "Post-commit sing-box rollback failed; retaining the fail-closed transition guard",
            );
        }
        let rollback = self.tx.dpi_switched;
        if !self.restore_dpi() {
            if self.tx.abandoned {
                return self.abandon("", "");
            }
            return self.rollback_failure(status,&format!("DPI reload rollback failed; preserving the fail-closed guards and rollback snapshot {}",self.tx.dpi_dir));
        }
        if !self.tx.sb_backup.is_empty() && self.tx.nft_backup.is_empty() && !self.drop_guard() {
            return self.rollback_failure(
                status,
                "Could not remove the sing-box transition guard after rollback",
            );
        }
        if !self.remove_dpi_guard() {
            return self.rollback_failure(
                status,
                "Could not remove the DPI transition guard after rollback",
            );
        }
        self.discard_dpi();
        if runtime_changed && !rollback {
            self.cleanup();
        } else {
            remove_file(&self.snapshot);
            self.resume_workers();
        }
        status
    }
    fn restart_uncommitted(&mut self) -> bool {
        if !self.sb_pid().is_empty() {
            return true;
        }
        if self.yield_stop("the sing-box restart") {
            return false;
        }
        log(
            "warn",
            "Starting the previous sing-box again: the failed transition never replaced its config",
        );
        self.start_sb() == 0
    }
    pub(super) fn abort_guarded(
        &mut self,
        status: u8,
        stage: &str,
        backup: &str,
        guard: bool,
    ) -> u8 {
        self.tx.candidate = None;
        self.discard_stage(stage);
        self.tx.committing = exists(backup);
        if self.yield_stop("its rollback") {
            return self.abandon("", backup);
        }
        if !guard {
            return self.abort(status, false);
        }
        if !self.tx.committing {
            if !self.restart_uncommitted() {
                if self.tx.abandoned {
                    return self.abandon("", backup);
                }
                return self.rollback_failure(status,"The previous sing-box did not come back after a failed transition; retaining the fail-closed nft guard");
            }
            if self.drop_guard() {
                return self.abort(status, false);
            }
        }
        if exists(backup) && self.restore_sb(backup, true) {
            return self.abort(status, false);
        }
        if self.tx.abandoned {
            return self.abandon("", backup);
        }
        self.rollback_failure(
            status,
            "Cross-component transition rollback failed; retaining the fail-closed nft guard",
        )
    }
}
