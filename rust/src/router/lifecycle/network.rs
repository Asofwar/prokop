use super::*;

pub(super) fn remove_backup(path: &str) {
    if path.is_empty() {
        return;
    }
    remove_file(path);
    remove_tree(format!("{path}.section-cache"));
}

// Snapshot only once even if a plan touches dnsmasq more than once.
// Keep the snapshot until the inverse operation actually succeeds.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DnsRollback {
    #[default]
    None,
    Configure,
    Restore,
}
impl DnsRollback {
    fn remember(self, forwarding: impl FnOnce() -> bool) -> Self {
        match self {
            Self::None if forwarding() => Self::Configure,
            Self::None => Self::Restore,
            _ => self,
        }
    }

    fn rollback(self, apply: impl FnOnce(&str) -> bool) -> Self {
        let action = match self {
            Self::Configure => "configure",
            Self::Restore => "restore",
            Self::None => return self,
        };
        if apply(action) {
            Self::None
        } else {
            self
        }
    }
}
impl Lifecycle<'_> {
    pub(super) fn remember_dns(&mut self) {
        self.tx.dns_undo = self
            .tx
            .dns_undo
            .remember(|| self.ok(DNS, &["has-prokop-dns"]));
    }
    pub(super) fn undo_dns(&mut self) -> bool {
        self.tx.dns_undo = self.tx.dns_undo.rollback(|op| self.ok(DNS, &[op, "force"]));
        self.tx.dns_undo == DnsRollback::None
    }
    pub(super) fn rebuild(&self) -> u8 {
        let mut args = vec!["nft-rebuild-runtime-from-uci"];
        args.extend(
            [
                "RT_TABLE_NAME",
                "NFT_TABLE_NAME",
                "NFT_LOCALV4_SET_NAME",
                "NFT_COMMON_SET_NAME",
                "NFT_PORT_SET_NAME",
                "NFT_IP_PORT_SET_NAME",
                "NFT_INTERFACE_SET_NAME",
                "NFT_FAKEIP_MARK",
                "NFT_OUTBOUND_MARK",
                "SB_FAKEIP_INET4_RANGE",
                "SB_TPROXY_INBOUND_PORT",
                "ZAPRET_PROVIDER_NFQWS_BIN",
                "ZAPRET_ROUTE_MARK_BASE",
                "ZAPRET_QUEUE_BASE",
                "ZAPRET_DESYNC_MARK",
                "ZAPRET_DESYNC_MARK_POSTNAT",
                "ZAPRET2_PROVIDER_NFQWS2_BIN",
                "ZAPRET2_ROUTE_MARK_BASE",
                "ZAPRET2_QUEUE_BASE",
                "ZAPRET2_DESYNC_MARK",
                "ZAPRET2_DESYNC_MARK_POSTNAT",
                "NFT_LOCALV6_SET_NAME",
                "NFT_COMMON6_SET_NAME",
                "NFT_IP_PORT6_SET_NAME",
                "SB_FAKEIP_INET6_RANGE",
                "SB_TPROXY_INBOUND6_ADDRESS",
            ]
            .map(|k| self.c(k)),
        );
        self.call(NFT, &args)
    }
    pub(super) fn populate_sets(&self) -> u8 {
        let mut args = vec![
            "nft-populate-runtime-sets-from-uci",
            self.populate.as_str(),
            &self.deferred,
        ];
        args.extend(
            [
                "NFT_TABLE_NAME",
                "NFT_COMMON_SET_NAME",
                "NFT_PORT_SET_NAME",
                "NFT_IP_PORT_SET_NAME",
                "NFT_INTERFACE_SET_NAME",
                "NFT_LOCALV4_SET_NAME",
                "NFT_FAKEIP_MARK",
                "NFT_COMMON6_SET_NAME",
                "NFT_IP_PORT6_SET_NAME",
                "NFT_LOCALV6_SET_NAME",
            ]
            .map(|k| self.c(k)),
        );
        self.call(NFT, &args)
    }
    pub(super) fn begin_nft(&mut self) -> bool {
        let Ok(file) = Temp::new() else {
            log(
                "fatal",
                "Failed to create nft candidate batch: mktemp returned no path",
            );
            return false;
        };
        // Keep mktemp's private inode. An unlink/recreate race could let a
        // second process replace an nft transaction in a shared /tmp.
        if checked_file(&file.0, "# Prokop nft candidate\n").is_err() {
            log("fatal", "Failed to write nft candidate batch");
            return false;
        }
        self.tx.candidate = Some(file);
        true
    }
    pub(super) fn validate_nft(&self) -> bool {
        self.tx
            .candidate
            .as_ref()
            .is_some_and(|file| self.ok(NFT, &["nft-validate-candidate-batch", &file.0]))
    }
    pub(super) fn finish_native(&mut self, success: bool) -> bool {
        if self
            .tx
            .native
            .take()
            .is_some_and(|native| native.finish(success).is_err())
        {
            log("error", "Could not finalize Native routes or DNS listeners");
            return false;
        }
        true
    }
    pub(super) fn commit_nft(&mut self, validated: bool) -> bool {
        let Some(file) = self.tx.candidate.take() else {
            return false;
        };
        let native = self
            .router
            .data("native-sections", json!({}))
            .and_then(|v| native::Native::prepare(v.as_array().ok_or_else(failed)?));
        let Ok(native) = native else { return false };
        self.tx.native = native;
        let op = if validated {
            "nft-commit-candidate-batch"
        } else {
            "nft-apply-candidate-batch"
        };
        if !self.ok(NFT, &[op, &file.0]) {
            self.finish_native(false);
            return false;
        }
        true
    }
    pub(super) fn discard_stage(&self, path: &str) {
        if !path.is_empty() {
            self.ok(SB, &["discard-config-stage", path]);
        }
    }
    pub(super) fn discard_restart(&mut self) {
        self.discard_stage(&self.restart_stage);
        self.restart_stage.clear();
    }
    fn prepared_output(&mut self, (status, out): (u8, String)) -> u8 {
        if status == 0 {
            self.deferred = out.trim().to_owned();
            self.prepared = "1".into()
        }
        status
    }
    pub(super) fn prepare_caches(&mut self, mode: &str) -> u8 {
        self.prepared_output(self.cap(
            SUB,
            &["prepare-caches", mode, &self.prepared, &self.no_refresh],
        ))
    }
    pub(super) fn init_config(&mut self) -> u8 {
        let result = self.cap(
            SB,
            &[
                "init-config",
                "0",
                &self.prepared,
                &self.no_refresh,
                &self.deferred,
                &self.restart_stage,
            ],
        );
        self.discard_restart();
        self.prepared_output(result)
    }
    pub(super) fn prepare_stage(&mut self, stage: &str) -> u8 {
        self.prepared_output(self.cap(
            SB,
            &[
                "prepare-config-stage",
                "0",
                &self.prepared,
                &self.no_refresh,
                &self.deferred,
                stage,
            ],
        ))
    }
    pub(super) fn yield_stop(&mut self, step: &str) -> bool {
        if !stop_requested() {
            return false;
        }
        if !self.tx.abandoned {
            log("info",&format!("Prokop reload abandoned before {step}: a stop was requested meanwhile; the runtime stays stopped"));
        }
        self.tx.abandoned = true;
        true
    }
    pub(super) fn start_sb(&self) -> u8 {
        if !self.ok(
            STATE,
            &["start-managed-sing-box-runtime", &self.pid_timeout],
        ) {
            return 1;
        }
        self.wait_sb()
    }
    pub(super) fn wait_sb(&self) -> u8 {
        self.call(
            STATE,
            &[
                "wait-prokop-stable-start",
                &self.rt,
                &self.table,
                &self.mark,
                &self.stable,
                &self.timeout,
            ],
        )
    }
    pub(super) fn stop_sb(&self) -> u8 {
        self.call(STATE, &["stop-managed-sing-box-runtime", &self.pid_timeout])
    }
    pub(super) fn drop_guard(&self) -> bool {
        self.ok(NFT, &["remove-transition-guard", &self.table, &self.mark])
    }
    pub(super) fn restore_sb(&mut self, backup: &str, guard: bool) -> bool {
        !backup.is_empty()
            && self.stop_sb() == 0
            && self.ok(SB, &["restore-config-stage", backup])
            && !self.yield_stop("the sing-box rollback")
            && self.start_sb() == 0
            && (!guard || self.drop_guard())
    }
    pub(super) fn stop_bootstrap(&self) -> bool {
        !exists(runtime_file("PROKOP_LIST_BOOTSTRAP_DIR", "list-bootstrap"))
            || self.ok(SB, &["list-bootstrap-stop"])
    }
    pub(super) fn sync_ks(&self, reason: &str, complete: bool) {
        if !complete {
            log(
                "info",
                "Kill-switch refresh deferred until the list generation is applied",
            );
            self.ok(KS, &["follow-stopped-config", reason, "reload-lock-held"]);
        } else if !self.ok(KS, &["sync", reason, "reload-lock-held"]) {
            log("warn","Kill-switch policy was not refreshed; the previously applied protection stays in place")
        }
    }
}

#[test]
fn dns_snapshot_survives_a_failed_rollback_and_is_consumed_once() {
    for (forwarding, op) in [(true, "configure"), (false, "restore")] {
        let undo = DnsRollback::None
            .remember(|| forwarding)
            .remember(|| panic!("duplicate snapshot"));
        let retry = undo.rollback(|action| {
            assert_eq!(action, op);
            false
        });
        assert_eq!(retry, undo);
        let complete = retry.rollback(|action| {
            assert_eq!(action, op);
            true
        });
        assert_eq!(complete, DnsRollback::None);
        complete.rollback(|_| panic!("already committed"));
    }
}
