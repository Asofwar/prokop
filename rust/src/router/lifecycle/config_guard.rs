use super::*;
use std::os::unix::fs::DirBuilderExt;

// config/snapshots compares the exact file bytes, including a trailing
// newline. Only the obsolete runtime flag is ignored.
pub(super) fn fingerprint() -> String {
    snapshots::fingerprint(&read(config_file()))
}
pub(super) fn no_retry(reason: &str) {
    let _ = checked_file(failure_file(), format!("reason={reason}\n"));
}
pub(super) fn shutdown(clean: bool) {
    let file = state_dir().join("shutdown_correctly");
    let value = format!("{}\n", bit(clean));
    if read(&file) != value && replace(&file, value.as_bytes(), 0o600).is_err() {
        log(
            "warn",
            &format!(
                "Could not record the Prokop runtime state in {}",
                file.display()
            ),
        )
    }
}
fn secret(cursor: &mut uci::Cursor) -> Result<()> {
    let path = format!("{}.settings.yacd_secret_key", uci::package());
    if !cursor.get(&path)?.trim().is_empty() {
        return Ok(());
    }
    let token = new_secret()?;
    let written = cursor.ask(json!([
        "commit_option",
        config_file(),
        path,
        token,
        true,
        env_or("PROKOP_UCI_CLI", "uci")
    ]))?;
    require(!text(&written).is_empty())?;
    if written == "written" {
        internal_change();
        log("info", "Generated the mandatory Clash API secret")
    }
    Ok(())
}
pub(super) fn legacy_refused(action: &str) -> bool {
    let Some(reason) = legacy_reason() else {
        return false;
    };
    log("fatal",&format!("Refusing Prokop {action}: Forkop is still active ({reason}). Run the Prokop installer to migrate: {}",installer()));
    no_retry("legacy_runtime_active");
    true
}
pub(super) fn failure_message(output: &str) -> &str {
    output
        .lines()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or("The configuration could not be validated. Aborted.")
}
impl Lifecycle<'_> {
    pub(super) fn get(&self, name: &str, fallback: &str) -> String {
        let path = format!("{}.settings.{name}", uci::package());
        self.router
            .cursor()
            .and_then(|mut c| {
                if !fallback.is_empty() && !c.exists(&path)? {
                    return Ok(fallback.to_string());
                }
                c.get(&path).map(|s| s.trim().to_string())
            })
            .unwrap_or_else(|_| fallback.to_string())
    }
    pub(super) fn setting(&self, name: &str, fallback: bool) -> bool {
        yes(&self.get(name, bit(fallback)))
    }
    pub(super) fn ensure_secret(&self) {
        if self
            .router
            .cursor()
            .and_then(|mut c| secret(&mut c))
            .is_err()
        {
            log("warn", "Could not generate the mandatory Clash API secret")
        }
    }
    pub(super) fn validate(&self) -> u8 {
        let status = self.call(VALIDATOR, &["check-requirements"]);
        if status != 0 {
            return status;
        }
        let (status, out) = self.cap(VALIDATOR, &["validate-runtime"]);
        if status != 0 {
            log(
                "fatal",
                &format!("Prokop configuration is invalid: {}", failure_message(&out)),
            )
        }
        status
    }
    pub(super) fn pending_reason(&self, reason: &str) -> bool {
        self.ok(STATE, &["mark-pending-reload", &pending(), reason])
    }
    pub(super) fn changed(&self, initial: &str, reason: &str) -> bool {
        if initial.is_empty() {
            return false;
        }
        let current = fingerprint();
        if current.is_empty() || current == initial {
            return false;
        }
        let context = if reason == "config_changed_during_reload" {
            "current reload"
        } else {
            "startup"
        };
        if self.pending_reason(reason) {
            log("info",&format!("Configuration changed during {context}; queued reload after {context} completes"));
            true
        } else {
            log("warn",&format!("Configuration changed during {context}, but pending reload could not be queued"));
            false
        }
    }
    pub(super) fn confirm(&self, initial: &str) {
        if fingerprint() != initial
            || quiet(
                "nft",
                &["list", "table", "inet", "ProkopConfigRestoreDpiGuard"],
            )
        {
            return;
        }
        if quiet(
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
        ) {
            log("info","Working configuration not confirmed as last known working: a failed transition kept its fail-closed guard");
            return;
        }
        let proof = state_dir().join(format!("lkg-proof.{}", stamp()));
        let _ = fs::DirBuilder::new().mode(0o700).create(state_dir());
        let result = OpenOptions::new()
            .mode(0o600)
            .create_new(true)
            .write(true)
            .open(&proof);
        let Ok(mut file) = result else {
            log(
                "info",
                "Working configuration not confirmed as last known working: proof_unavailable",
            );
            return;
        };
        let written = file.write_all(initial.as_bytes()).is_ok();
        drop(file);
        if written {
            let (_, out) = self.cap(
                "config/snapshots",
                &["confirm-working", "lifecycle", &proof.to_string_lossy()],
            );
            let answer: Value = serde_json::from_str(&out).unwrap_or_default();
            if answer["status"] == "not_confirmed" {
                log(
                    "info",
                    &format!(
                        "Working configuration not confirmed as last known working: {}",
                        answer.s("reason")
                    ),
                )
            }
        } else {
            log(
                "info",
                "Working configuration not confirmed as last known working: proof_unavailable",
            )
        }
        remove_file(proof)
    }
    pub(super) fn finish_status(&self, status: u8, initial: &str) -> u8 {
        if status == 0 {
            self.ok(TRAFFIC, &["sync"]);
            self.confirm(initial);
            self.changed(initial, "config_changed_during_reload");
        }
        status
    }
    pub(super) fn stopped(&self) {
        shutdown(true);
        self.ok(STATE, &["clear-reload-state", &self.state, &self.snapshot]);
    }
}
