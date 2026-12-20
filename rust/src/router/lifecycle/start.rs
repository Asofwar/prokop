use super::*;
type Start = std::result::Result<(), u8>;

fn check(code: u8) -> Start {
    if code == 0 {
        Ok(())
    } else {
        Err(code)
    }
}
fn phase(name: &str, code: u8) -> Start {
    check(code).inspect_err(|_| {
        log(
            "fatal",
            &format!("Startup phase '{name}' failed with exit status {code}"),
        )
    })
}
fn abort(message: &str) -> Start {
    log("fatal", message);
    Err(1)
}
impl Lifecycle<'_> {
    fn before_starting(&self, phase: &str) -> Start {
        if self.watch_stop && stop_requested() {
            log(
                "info",
                &format!("Prokop start abandoned before {phase}: a stop was requested meanwhile"),
            );
            Err(1)
        } else {
            Ok(())
        }
    }
    fn bootstrap_lists(&mut self) -> Start {
        if self.ok(UPDATES, &["restore-list-cache"]) {
            return Ok(());
        }
        log(
            "info",
            "Preparing the initial list generation before starting routing",
        );
        let (status, out) = self.cap(SB, &["list-bootstrap-start", &self.deferred]);
        if status != 0 {
            self.ok(SB, &["list-bootstrap-stop"]);
            return abort("The temporary sing-box for the list download through the rule's proxy did not start, and the lists download only through that proxy. Aborted.");
        }
        self.deferred = out.trim().into();
        let prepared = self.ok(UPDATES, &["prepare-list-cache"]);
        if !self.ok(SB, &["list-bootstrap-stop"]) {
            return abort("The temporary sing-box for the list download did not stop. Aborted.");
        }
        if !prepared || !self.ok(UPDATES, &["restore-list-cache"]) {
            return abort("No valid active list generation is available. Aborted rather than starting a partial routing policy.");
        }
        Ok(())
    }
    fn startup_policy(&mut self, lists: bool) -> Start {
        if !self.begin_nft() {
            return phase("nft-candidate-begin", 1);
        }
        phase("nft-rebuild", self.rebuild())?;
        phase(
            "sing-box-service-configure",
            self.call(SB, &["configure-service"]),
        )?;
        self.lists_complete = !lists;
        if lists
            && (self.ok(UPDATES, &["runtime-list-cache-active"])
                || self.ok(UPDATES, &["list-cache-valid"]))
        {
            let status = self.call(UPDATES, &["apply-list-cache"]);
            if status != 0 {
                log(
                    "fatal",
                    "Persistent list cache could not be applied. Aborted.",
                );
                return phase("active-list-generation", status);
            }
            self.lists_complete = true;
        }
        phase("nft-runtime-sets", self.populate_sets())?;
        if !self.commit_nft(false) {
            log("fatal","Candidate nftables policy could not be applied; the active policy was left unchanged");
            return phase("nft-candidate-apply", 1);
        }
        self.finish_native(true);
        if self.lists_complete {
            remove_file(lists_pending())
        } else {
            let _ = checked_file(lists_pending(), "start\n");
        }
        Ok(())
    }
    fn start_main(&mut self) -> Start {
        log("info", "Starting Prokop");
        remove_file(failure_file());
        self.ensure_secret();
        check(self.validate())?;
        self.initial = fingerprint();
        phase(
            "bridge-netfilter",
            self.call(NFT, &["ensure-bridge-netfilter-disabled"]),
        )?;
        self.ok(STATE, &["sync-time-if-needed"]);
        phase("runtime-dirs", self.call(SUB, &["ensure-runtime-dirs"]))?;
        if !self.acquire_sub() {
            return Err(1);
        }
        let status = self.prepare_caches("startup");
        if status != 0 {
            log("fatal", "Subscription caches are not ready. Aborted.");
            return phase("subscription-caches", status);
        }
        if !self.stop_bootstrap() {
            return abort("A temporary sing-box left by an earlier start did not stop. Aborted.");
        }
        let lists = self.ok(STATE, &["has-list-update-sources"]);
        if lists {
            self.bootstrap_lists()?;
        }
        self.before_starting("the nftables policy")?;
        let result = self.startup_policy(lists);
        self.tx.candidate = None;
        result?;
        phase("sing-box-config", self.init_config())?;
        phase("cron-refresh", self.refresh_cron("start"))?;
        self.before_starting("sing-box")?;
        self.ok(BYEDPI, &["start-runtime"]);
        check(self.start_sb()).inspect_err(|_| {
            log(
                "fatal",
                "sing-box did not reach a stable running state after start. Aborted.",
            )
        })?;
        check(self.call(PRIORITY, &["start-runtime"]))
            .inspect_err(|_| log("fatal", "Failed to start Priority runtime. Aborted."))?;
        check(self.call(SUB, &["run-deferred-bootstrap", &self.deferred]))?;
        self.before_starting("the DPI providers")?;
        self.release_sub();
        self.ok(ZAPRET, &["start-runtime"]);
        self.ok(ZAPRET2, &["start-runtime"]);
        Ok(())
    }
    pub(super) fn start_impl(&mut self) -> u8 {
        self.watch_stop = true;
        if let Err(code) = self.start_main() {
            return code;
        }
        if self.before_starting("dnsmasq").is_err() {
            return 1;
        }
        let status = self.apply_dns(true);
        if status != 0 {
            return status;
        }
        shutdown(false);
        let status = self.call(
            STATE,
            &[
                "write-current-reload-state-clean",
                &self.state,
                &self.format,
                &self.vars["PROKOP_RULE_CONDITION_CACHE_DIR"],
            ],
        );
        if status != 0 {
            return status;
        }
        self.keep_cron(&self.state);
        if self
            .before_starting("the DNS-failover and background workers")
            .is_err()
        {
            return 1;
        }
        let status = self.call(FAILOVER, &["start-runtime"]);
        if status != 0 {
            log("fatal", "Failed to start DNS failover runtime");
            return status;
        }
        self.sync_ks("start", self.lists_complete);
        if self.ok(STATE, &["has-list-update-sources"]) {
            let _ = checked_file(refresh_file(), "due\n");
            self.background(UPDATES, &["list-update-after-start"]);
        } else {
            self.background(SERVICE, &["refresh-rulesets-after-start"]);
        }
        self.background(API, &["get-system-info"]);
        self.background(API, &["automatic-latency-test", "resume"]);
        self.ok(TRAFFIC, &["sync"]);
        0
    }
    pub(super) fn apply_dns(&self, start: bool) -> u8 {
        if !self.setting("dont_touch_dhcp", false) {
            self.call(DNS, &[if start { "configure" } else { "restore" }])
        } else if self.ok(DNS, &["has-managed-state"]) {
            self.call(DNS, &["restore", "force"])
        } else {
            0
        }
    }
    fn refused(&mut self, why: &str) -> u8 {
        log("fatal", why);
        self.release_sub();
        if !self.running() && !self.ok(DNS, &["restore"]) {
            log(
                "warn",
                "Could not hand DNS back to dnsmasq after the refused start",
            )
        }
        1
    }
    pub(super) fn running(&self) -> bool {
        self.ok(
            STATE,
            &["prokop-running", &self.rt, &self.table, &self.mark],
        )
    }
    pub(super) fn stable_running(&self) -> bool {
        self.ok(
            STATE,
            &[
                "prokop-stably-running",
                &self.rt,
                &self.table,
                &self.mark,
                &self.min_age,
            ],
        )
    }
    pub(super) fn stable_start(&self) -> u8 {
        self.call(
            STATE,
            &[
                "wait-prokop-stable-start",
                &self.rt,
                &self.table,
                &self.mark,
                &self.min_age,
                "8",
            ],
        )
    }
    fn start_inner(&mut self) -> u8 {
        remove_file(failure_file());
        if exists(&self.marker)
            && !self.ok(
                STATE,
                &[
                    "wait-managed-upgrade-sing-box-exit",
                    &self.marker,
                    &env_or("PROKOP_MANAGED_UPGRADE_SING_BOX_WAIT_SECONDS", "15"),
                    &self.max_age,
                ],
            )
        {
            return self.refused(
                "Refusing Prokop start: managed upgrade sing-box provenance did not resolve safely",
            );
        }
        if !self.stop_bootstrap() {
            log(
                "warn",
                "A temporary sing-box left by an earlier start did not stop",
            )
        }
        if self.ok(STATE, &["sing-box-process-conflict"]) {
            return self.refused("Refusing Prokop start: sing-box process ownership is ambiguous; preserving the existing runtime");
        }
        if quiet(
            "nft",
            &["list", "table", "inet", &format!("{}DpiGuard", self.table)],
        ) {
            no_retry("runtime_guard_active");
            return self.refused("Refusing Prokop start: a failed transition kept the fail-closed DPI guard (runtime_guard_active); restart Prokop to recover");
        }
        if self.stable_running() {
            self.release_sub();
            if quiet(
                "nft",
                &[
                    "list",
                    "chain",
                    "inet",
                    &self.table,
                    "prokop_transition_guard",
                ],
            ) {
                log("fatal","Refusing duplicate Prokop start: the failed-transition guard is still active (runtime_guard_active); preserving the fail-closed runtime; restart Prokop to recover");
                return 1;
            }
            if quiet(
                "nft",
                &["list", "table", "inet", "ProkopConfigRestoreDpiGuard"],
            ) {
                log("fatal","Refusing duplicate Prokop start: the DPI guard of an unfinished configuration restore is still active (runtime_guard_active); restore the last known working snapshot to recover");
                return 1;
            }
            log(
                "info",
                "Prokop is already stably running; treating duplicate start as successful",
            );
            return 0;
        }
        let lost = !exists(self.get("cache_path", "/tmp/sing-box/cache.db"));
        let status = self.start_impl();
        self.release_sub();
        if status != 0 {
            self.cleanup();
            return status;
        }
        self.changed(&self.initial, "config_changed_during_start");
        let status = self.stable_start();
        if status != 0 {
            log(
                "warn",
                "Startup verification failed after Prokop was started; rolling back DNS changes",
            );
            self.cleanup();
            return status;
        }
        if lost {
            self.restore_selectors(&selectors::saved())
        }
        let signature = self.out(
            API,
            &["proxy-outbounds-signature", &self.get("config_path", "")],
        );
        if signature.trim().is_empty() {
            log("info","Automatic latency test was not scheduled at startup because no testable proxy outbounds were found")
        } else if !self.ok(
            UPDATES,
            &["schedule-automatic-latency-test", signature.trim()],
        ) {
            log(
                "warn",
                "Automatic latency test could not be scheduled at startup",
            )
        } else {
            self.background(API, &["automatic-latency-test", "new"]);
        }
        0
    }
    pub(super) fn mark_start(&self) {
        let _ =
            process::Identity::record(start_file(), process::foreground_pid(self.router, SERVICE));
    }
    pub(super) fn explicit_start(&self) {
        let _ = replace(
            Path::new(&explicit_file()),
            format!("{}\n", stamp()).as_bytes(),
            0o600,
        );
    }
    pub(super) fn start(&mut self) -> u8 {
        if legacy_refused("start") {
            return 1;
        }
        self.mark_start();
        self.explicit_start();
        remove_file(stop_file());
        let status = self.start_inner();
        remove_file(start_file());
        status
    }
}
