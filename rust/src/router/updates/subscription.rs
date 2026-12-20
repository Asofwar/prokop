//! A slow download does not hold reload.lock. At publication take locks
//! in reload -> subscription order, never waiting for the second while
//! holding the first. Drop both before servicing a queued reload.
use super::*;
use std::time::Instant;
const PROVIDER: &str = "singbox/providers";
fn pending() -> String {
    runtime_file("PROKOP_PENDING_RELOAD_FILE", "reload.pending")
}
fn mark_pending(router: &Router, why: &str) {
    state(router, &["mark-pending-reload", &pending(), why]);
}
fn run_pending(router: &Router) {
    state(
        router,
        &[
            "run-pending-reload-if-requested",
            &pending(),
            &service_init(),
        ],
    );
}
pub(super) fn schedule(signature: &str) -> Result<()> {
    require(!signature.is_empty())?;
    let path = env_or(
        "PROKOP_AUTOMATIC_LATENCY_PENDING_FILE",
        "/etc/prokop/automatic-latency-test.pending",
    );
    let value = read_json(&path);
    if value.s("format") == "1" && value["signature"] == signature {
        log("info","Automatic latency test is already pending for the current proxy set; coalescing the request");
        return Ok(());
    }
    private_json(
        path,
        &json!({"format":"1","signature":signature,"scheduled_at":seconds(),"failures":0,"retry_after":0}),
    )?;
    log(
        "info",
        "Automatic latency test scheduled because the final proxy set changed",
    );
    Ok(())
}
fn diagnostic(router: &Router, args: &[&str]) -> Command {
    optional_module(router, "PROKOP_DIAGNOSTICS_UC", "diagnostics/runtime", args)
}
fn signature(router: &Router, path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    capture(&mut diagnostic(
        router,
        &["proxy-outbounds-signature", path],
    ))
    .unwrap_or_default()
    .trim()
    .to_owned()
}
fn runtime(router: &Router, args: &[&str]) -> bool {
    let mut cmd = module(router, RUNTIME, args);
    cmd.envs(singbox::cache_env(router));
    let Ok((status, output)) = combined(&mut cmd) else {
        return false;
    };
    log_lines(&output, "debug", "sing-box runtime: ");
    status == 0
}
struct Prefetch(String);
impl Drop for Prefetch {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}
struct Update<'a> {
    router: &'a Router,
    force: bool,
    section: &'a str,
    index: &'a str,
}
enum Applied {
    Unchanged,
    Changed,
}
impl Update<'_> {
    fn prefetch(&self) -> Option<Prefetch> {
        let dir = output("mktemp", &["-d"]).trim().to_owned();
        if dir.is_empty() {
            return None;
        }
        let tmp = Prefetch(dir);
        let mut cmd = subcommand(
            self.router,
            &[
                "prefetch-request",
                bit(self.force),
                self.section,
                self.index,
                &tmp.0,
            ],
        );
        silent(&mut cmd).then_some(tmp)
    }
    fn acquire(&self) -> std::result::Result<(Held<'_>, Held<'_>), &'static str> {
        let update = runtime_file(
            "PROKOP_SUBSCRIPTION_UPDATE_LOCK_DIR",
            "subscription-update.lock",
        );
        let wait = number_env("PROKOP_SUBSCRIPTION_LOCK_WAIT_SECONDS", 300);
        let mut started = None;
        let mut remaining = self.force.then_some(300);
        loop {
            let reload =
                Held::acquire(self.router, &reload_dir(), remaining).ok_or("reload_busy")?;
            if let Some(lock) = Held::acquire(self.router, &update, None) {
                return Ok((reload, lock));
            }
            drop(reload);
            run_pending(self.router);
            if !self.force {
                return Err("subscription_update_busy");
            }
            let start=started.get_or_insert_with(||{
                log("info","Another subscription download holds the subscription update lock; waiting for it without the reload lock");
                Instant::now()
            });
            let left = wait.saturating_sub(start.elapsed().as_secs());
            if left == 0 {
                return Err("subscription_update_busy");
            }
            let probe = Held::acquire(self.router, &update, Some(left))
                .ok_or("subscription_update_busy")?;
            drop(probe);
            remaining = Some(wait.saturating_sub(start.elapsed().as_secs()));
        }
    }
    fn request(&self, cached: Option<&Prefetch>) -> Result<(u64, u64)> {
        let mut cmd = subcommand(
            self.router,
            &["update-request", bit(self.force), self.section, self.index],
        );
        if let Some(dir) = cached {
            cmd.env("PROKOP_SUBSCRIPTION_PREFETCH_DIR", &dir.0);
        }
        let response = capture(&mut cmd).unwrap_or_default();
        let summary = response.trim();
        let fields: Vec<_> = summary.split_ascii_whitespace().map(decimal).collect();
        let [Some(updated), Some(errors), Some(unchanged), Some(superseded)] = fields.as_slice()
        else {
            log(
                "error",
                "Subscription update failed or returned an invalid summary",
            );
            return Err(failed());
        };
        if summary.contains(['\n', '\r']) {
            log(
                "error",
                "Subscription update failed or returned an invalid summary",
            );
            return Err(failed());
        }
        if *updated == 0 {
            if *superseded > 0 {
                log(
                    "info",
                    "Subscription update was superseded by newer configuration",
                );
            } else if *errors > 0 {
                log(
                    "info",
                    "Subscription update finished with errors; keeping the last working cache",
                );
                return Err(failed());
            } else if *unchanged > 0 {
                log("info", "Subscription update completed: no changes detected");
            } else {
                log("info", "No subscription rules are due for update");
            }
        }
        Ok((*updated, *errors))
    }
    fn locked(&self, cached: Option<&Prefetch>) -> Result<Applied> {
        let router = self.router;
        let config = router.settings().unwrap_or_default().s("config_path");
        let before = signature(router, &config);
        let (updated, errors) = self.request(cached)?;
        if updated == 0 {
            return Ok(Applied::Unchanged);
        }
        if !state(
            router,
            &[
                "runtime-apply-allowed",
                &env_or("NFT_TABLE_NAME", "ProkopTable"),
            ],
        ) {
            if !state(router, &["stop-requested"]) && state(router, &["sing-box-service-running"]) {
                mark_pending(router, "subscription_update");
                log("warn","Subscription cache was updated, but the Prokop runtime could not be checked; a reload was queued to apply it");
            } else {
                log("info","Subscription cache was updated; Prokop is stopped, so its runtime was left unchanged");
            }
            return Ok(Applied::Unchanged);
        }
        log("info", "Reloading sing-box to apply updated subscriptions");
        let (status, text) = combined(&mut module(
            router,
            "config/validator",
            &["validate-runtime"],
        ))?;
        if status != 0 {
            let first = text
                .lines()
                .map(str::trim)
                .find(|s| !s.is_empty())
                .unwrap_or("The configuration could not be validated. Aborted.");
            return Err(fatal(&format!("Prokop configuration is invalid: {first}")));
        }
        require(runtime(router, &["configure-service"]))?;
        if !Stage::new(router)?.apply()? {
            return Ok(Applied::Unchanged);
        }
        if exists(pending()) {
            log(
                "info",
                "A queued reload has not been applied yet; leaving the recorded reload state to it",
            );
        } else {
            require(state(
                router,
                &[
                    "write-current-reload-state-clean",
                    &runtime_file("PROKOP_RELOAD_STATE_FILE", "reload-state"),
                    &env_or("PROKOP_RELOAD_STATE_FORMAT", "1"),
                    &runtime_file("PROKOP_RULE_CONDITION_CACHE_DIR", "rule-condition-cache"),
                ],
            ))?;
        }
        let after = signature(router, &config);
        let mut result = Applied::Unchanged;
        if !after.is_empty() && after != before {
            if schedule(&after).is_ok() {
                result = Applied::Changed;
            } else {
                log("warn","The proxy set changed, but the persistent automatic latency pending marker could not be written");
            }
        } else {
            log("info","Subscription data was refreshed, but the final usable proxy set is unchanged; automatic latency test was not scheduled");
        }
        if errors > 0 {
            log("info","Subscription update applied for changed rules; failed rules kept their previous cache");
        } else {
            log("info", "Subscription update completed");
        }
        Ok(result)
    }
    fn run(&self) -> Result<u8> {
        let router = self.router;
        let (status, out) = combined(&mut subcommand(router, &["ensure-runtime-dirs"]))?;
        log_lines(&out, "debug", "subscription cache: ");
        require(status == 0)?;
        let flight = Held::acquire(
            router,
            &runtime_file(
                "PROKOP_SUBSCRIPTION_FLIGHT_LOCK_DIR",
                "subscription-flight.lock",
            ),
            None,
        );
        if flight.is_none() && !self.force {
            log(
                "info",
                "Subscription update is already downloading; skipping this run",
            );
            return Ok(0);
        }
        let cached = flight.as_ref().and_then(|_| self.prefetch());
        let (reload, update) = match self.acquire() {
            Ok(locks) => locks,
            Err(busy) => {
                let message = if busy == "reload_busy" {
                    "Prokop reload is already running; skipping subscription update"
                } else {
                    "Subscription update is already running"
                };
                log("info", message);
                if !self.force {
                    return Ok(0);
                }
                mark_pending(router, busy);
                eprintln!("{message}");
                return Ok(2);
            }
        };
        let result = self.locked(cached.as_ref());
        drop(cached);
        drop(update);
        drop(reload);
        run_pending(router);
        if matches!(result?, Applied::Changed) {
            spawn_background(&diagnostic(router, &["automatic-latency-test", "new"]));
        }
        Ok(0)
    }
}

fn helpers(router: &Router, start: bool) -> bool {
    let priority = |op| {
        silent(&mut optional_module(
            router,
            "PROKOP_PRIORITY_UC",
            "singbox/priority",
            &[op],
        ))
    };
    let dns = |op| {
        silent(&mut optional_module(
            router,
            "PROKOP_DNS_FAILOVER_UC",
            "singbox/dns_failover",
            &[op],
        ))
    };
    if start {
        state(router, &["stop-requested"]) || priority("start-runtime") && dns("start-runtime")
    } else {
        dns("stop-runtime");
        priority("stop-runtime");
        true
    }
}

struct Stage<'a> {
    router: &'a Router,
    config: Temp,
    backup: Temp,
    timeout: String,
}
impl Drop for Stage<'_> {
    fn drop(&mut self) {
        silent(&mut module(
            self.router,
            RUNTIME,
            &["discard-config-stage", &self.config.0],
        ));
        silent(&mut module(
            self.router,
            RUNTIME,
            &["discard-config-backup", &self.backup.0],
        ));
    }
}
impl<'a> Stage<'a> {
    fn new(router: &'a Router) -> Result<Self> {
        let stage = Self {
            router,
            config: Temp::new()?,
            backup: Temp::new()?,
            timeout: env_or("PROKOP_SING_BOX_RELOAD_PID_TIMEOUT", "15"),
        };
        remove_file(&stage.backup.0);
        Ok(stage)
    }
    fn transition(&self, name: &str) -> bool {
        state(self.router, &[name, &self.timeout])
    }
    fn stopped(&self) -> bool {
        state(self.router, &["stop-requested"])
    }
    fn rollback(&self) -> bool {
        if !self.transition("stop-managed-sing-box-runtime") {
            return false;
        }
        if exists(&self.backup.0)
            && !silent(&mut module(
                self.router,
                RUNTIME,
                &["restore-config-stage", &self.backup.0],
            ))
        {
            return false;
        }
        if self.stopped() {
            return true;
        }
        if !self.transition("start-managed-sing-box-runtime") {
            return false;
        }
        if !self.stopped() && !self.transition("wait-single-ready-sing-box-runtime") {
            log(
                "warn",
                "The restored sing-box runtime is not ready yet; starting its workers anyway",
            );
        }
        true
    }
    fn failure(self, reason: &str) -> Result<bool> {
        log("error", reason);
        let router = self.router;
        let restored = self.rollback();
        drop(self);
        if restored {
            helpers(router, true);
        } else {
            log(
                "fatal",
                "Subscription runtime update rollback failed; sing-box remains stopped",
            );
        }
        Err(failed())
    }
    fn hot(&self) -> bool {
        if !silent(&mut optional_module(
            self.router,
            "PROKOP_PROVIDERS_UC",
            PROVIDER,
            &["requested"],
        )) {
            return false;
        }
        helpers(self.router, false);
        let status = execute(&mut optional_module(
            self.router,
            "PROKOP_PROVIDERS_UC",
            PROVIDER,
            &["hot-apply", &self.config.0],
        ));
        if !matches!(status, 0 | 3) {
            log("error","The previous provider files could not be put back; restarting sing-box with the updated subscriptions");
        }
        status == 0
    }
    fn apply(self) -> Result<bool> {
        if !runtime(
            self.router,
            &["prepare-config-stage", "0", "1", "1", "", &self.config.0],
        ) {
            log(
                "error",
                "Failed to prepare sing-box configuration after subscription update",
            );
            return Err(failed());
        }
        let hot = self.hot();
        if !hot {
            helpers(self.router, false);
            if !self.transition("stop-managed-sing-box-runtime") {
                let router = self.router;
                drop(self);
                helpers(router, true);
                log("error","Refusing subscription runtime update: the previous sing-box runtime did not stop safely");
                return Err(failed());
            }
        }
        if !runtime(
            self.router,
            &["commit-config-stage", &self.config.0, &self.backup.0],
        ) {
            return self.failure("Failed to publish sing-box configuration after subscription update; restoring the previous runtime");
        }
        if self.stopped() {
            log(
                "info",
                if hot {
                    "Prokop is stopping; the updated subscriptions were applied and the workers stay stopped"
                } else {
                    "Prokop is stopping; the updated subscriptions were saved and sing-box stays stopped"
                },
            );
            return Ok(false);
        }
        if !hot {
            if !self.transition("start-managed-sing-box-runtime") {
                return self.failure("Failed to start sing-box after subscription update; restoring the previous runtime");
            }
            if !self.transition("wait-single-ready-sing-box-runtime") {
                if self.stopped() {
                    log("info","Prokop is stopping; the updated subscriptions were saved and the workers stay stopped");
                    return Ok(false);
                }
                return self.failure("sing-box did not become ready after subscription update; restoring the previous runtime");
            }
        }
        if !helpers(self.router, true) {
            helpers(self.router, false);
            return self.failure("Failed to restart auxiliary runtimes after subscription update; restoring the previous runtime");
        }
        Ok(true)
    }
}
pub(super) fn run(router: &Router, force: bool, section: &str, index: &str) -> Result<u8> {
    if !force {
        if paused() {
            return Ok(0);
        }
        log("info", "Starting due subscription update");
    } else if section.is_empty() {
        log("info", "Starting subscription update");
    } else {
        log(
            "info",
            &format!("Starting subscription update for rule '{section}'"),
        );
    }
    Update {
        router,
        force,
        section,
        index,
    }
    .run()
}
