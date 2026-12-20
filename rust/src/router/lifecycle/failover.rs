use super::*;

impl Lifecycle<'_> {
    pub(super) fn sb_pid(&self) -> String {
        self.out(STATE, &["sing-box-service-runtime-pid"])
            .trim()
            .to_owned()
    }
    fn verify_dns(&self, candidate: &str) -> bool {
        for attempt in 0..8 {
            if stop_requested() {
                return false;
            }
            if self.ok(FAILOVER, &["verify-state", candidate]) {
                return true;
            }
            if attempt < 7 {
                pause();
            }
        }
        false
    }
    fn switch_dns(&self, candidate: &str) -> u8 {
        if !self.ok(STATE, &["runtime-apply-allowed", &self.table]) {
            log(
                "info",
                "DNS failover switch skipped: Prokop is stopped or stopping",
            );
            return 1;
        }
        if self.stop_sb() != 0 {
            return 1;
        }
        let start = || {
            self.call(
                STATE,
                &["start-managed-sing-box-runtime", &self.pid_timeout],
            )
        };
        let (code, data) = self.cap(SB, &["patch-dns-config", candidate]);
        if code != 0 {
            if !stop_requested() {
                start();
            }
            return code;
        }
        let mut fields = data.trim().split('\t');
        let changed = fields.next() == Some("1");
        let backup = fields.next().unwrap_or_default();
        let mut status = if stop_requested() {
            log("info","Prokop is stopping; the DNS failover switch was abandoned and sing-box stays stopped");
            1
        } else {
            start()
        };
        if status == 0
            && ((changed && !self.verify_dns(candidate))
                || stop_requested()
                || !self.ok(FAILOVER, &["commit-state", candidate]))
        {
            status = 1
        }
        if !backup.is_empty() {
            if status != 0 {
                if !stop_requested() {
                    log(
                        "error",
                        "DNS failover apply failed; restoring the previous sing-box configuration",
                    )
                }
                if self.stop_sb() == 0
                    && self.ok(SB, &["restore-dns-config", backup])
                    && !stop_requested()
                {
                    start();
                }
            }
            remove_file(backup)
        }
        status
    }
    pub(super) fn dns_failover_apply(&self, candidate: &str) -> u8 {
        if !exists(candidate) {
            return 1;
        }
        if !self.ok(
            STATE,
            &[
                "acquire-runtime-dir-lock-wait",
                &reload_dir(),
                &my_pid(),
                "2",
            ],
        ) {
            return 2;
        }
        let status = self.switch_dns(candidate);
        self.ok(
            STATE,
            &["release-runtime-dir-lock", &reload_dir(), &my_pid()],
        );
        if exists(pending()) {
            self.ok(
                STATE,
                &[
                    "run-pending-reload-if-requested",
                    &pending(),
                    &service_init(),
                ],
            );
        }
        status
    }
}
