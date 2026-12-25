//! A lifecycle invocation owns both locks and all transition state. A stop
//! wins even while another command is checking a candidate or rolling back.
mod config_guard;
mod failover;
mod network;
mod reload_flow;
mod rollback;
mod selectors;
pub(super) use selectors::{remember, selectable};
mod start;
mod stop;
pub(super) mod workers;
use super::reload::Plan;
use super::*;
use config_guard::*;
use std::collections::BTreeMap;

const STATE: &str = "service/state";
const SERVICE: &str = "service/lifecycle";
const UI: &str = "service/ui";
const DNS: &str = "dns/apply";
const NFT: &str = "nft/apply";
const SB: &str = "singbox/runtime";
const PRIORITY: &str = "singbox/priority";
const FAILOVER: &str = "singbox/dns_failover";
const SUB: &str = "subscription/cache";
const RULESET: &str = "singbox/ruleset_cache";
const UPDATES: &str = "components/updates";
const VALIDATOR: &str = "config/validator";
const ZAPRET: &str = "providers/zapret/runtime";
const ZAPRET2: &str = "providers/zapret2/runtime";
const BYEDPI: &str = "providers/byedpi/runtime";
const KS: &str = "killswitch/runtime";
const HEALTH: &str = "diagnostics/health";
const API: &str = "diagnostics/runtime";
const TRAFFIC: &str = "diagnostics/traffic";

#[derive(Default)]
struct Transition {
    candidate: Option<Temp>,
    native: Option<native::Native>,
    dpi_dir: String,
    dpi_switched: bool,
    dpi_plan: Plan,
    nft_backup: String,
    nft_committed: bool,
    sb_backup: String,
    dns_undo: network::DnsRollback,
    dpi_guard: bool,
    abandoned: bool,
    paused: bool,
    committing: bool,
}

struct Lifecycle<'a> {
    router: &'a Router,
    vars: BTreeMap<&'static str, String>,
    constants: Value,
    state: String,
    snapshot: String,
    format: String,
    table: String,
    rt: String,
    mark: String,
    min_age: String,
    stable: String,
    timeout: String,
    pid_timeout: String,
    marker: String,
    max_age: String,
    cli_lock: bool,
    sub_lock: bool,
    lists_complete: bool,
    watch_stop: bool,
    prepared: String,
    no_refresh: String,
    deferred: String,
    restart_stage: String,
    populate: String,
    rule_cache: bool,
    cron_failed: bool,
    initial: String,
    tx: Transition,
}
fn pending() -> String {
    runtime_file("PROKOP_PENDING_RELOAD_FILE", "reload.pending")
}
fn sub_lock() -> String {
    runtime_file(
        "PROKOP_SUBSCRIPTION_UPDATE_LOCK_DIR",
        "subscription-update.lock",
    )
}
fn retry_file() -> String {
    runtime_file("PROKOP_START_RETRY_FILE", "start.retry")
}
fn failure_file() -> String {
    runtime_file("PROKOP_START_FAILURE_FILE", "start.failure")
}
fn start_file() -> String {
    runtime_file("PROKOP_START_IN_PROGRESS_FILE", "start.in-progress")
}
fn explicit_file() -> String {
    runtime_file("PROKOP_EXPLICIT_START_FILE", "start.explicit")
}
fn list_reload() -> String {
    runtime_file("PROKOP_LIST_UPDATE_RELOAD_FILE", "list-update.reload")
}
fn lists_pending() -> String {
    runtime_file("PROKOP_RUNTIME_LISTS_PENDING_FILE", "runtime-lists.pending")
}
fn refresh_file() -> String {
    runtime_file(
        "PROKOP_RULESET_REFRESH_AFTER_LIST_FILE",
        "ruleset-refresh-after-list",
    )
}
fn trigger_file() -> String {
    runtime_file("PROKOP_SERVICE_TRIGGER_SYNC_FILE", "service-triggers.sync")
}

impl<'a> Lifecycle<'a> {
    fn new(router: &'a Router) -> Result<Self> {
        let constants = router.data("constants", json!({}))?;
        let mut vars = singbox::cache_env(router);
        for (key, name) in [
            ("PROKOP_SYSTEM_INFO_CACHE_FILE", "system-info.json"),
            ("PROKOP_RULE_CONDITION_CACHE_DIR", "rule-condition-cache"),
            (
                "PROKOP_SUBSCRIPTION_BOOTSTRAP_RETRY_PID_FILE",
                "subscription-bootstrap-retry.pid",
            ),
            ("PROKOP_DNS_FAILOVER_STATE_FILE", "dns-failover.json"),
            ("PROKOP_DNS_FAILOVER_PID_FILE", "dns-failover.pid"),
            (
                "PROKOP_SUBSCRIPTION_UPDATE_LOCK_DIR",
                "subscription-update.lock",
            ),
        ] {
            vars.insert(key, runtime_file(key, name));
        }
        vars.insert("PROKOP_RELOAD_LOCK_DIR", reload_dir());
        for key in [
            "PROKOP_BIN",
            "SB_SERVICE_MIXED_INBOUND_ADDRESS",
            "SB_SERVICE_MIXED_INBOUND_PORT",
            "SB_VARIANT_STATE_FILE",
            "SB_VERSION_STATE_FILE",
            "ZAPRET_PROVIDER_NFQWS_BIN",
            "ZAPRET2_PROVIDER_NFQWS2_BIN",
            "BYEDPI_BIN",
        ] {
            vars.insert(key, constants.s(key));
        }
        Ok(Self {
            router,
            vars,
            state: runtime_file("PROKOP_RELOAD_STATE_FILE", "reload-state"),
            snapshot: runtime_file(
                "PROKOP_RELOAD_STATE_SNAPSHOT_FILE",
                &format!("reload-state.snapshot.{}", stamp()),
            ),
            format: env_or("PROKOP_RELOAD_STATE_FORMAT", "1"),
            table: constants.s("NFT_TABLE_NAME"),
            rt: constants.s("RT_TABLE_NAME"),
            mark: constants.s("NFT_FAKEIP_MARK"),
            constants,
            min_age: env_or("PROKOP_RUNTIME_STABLE_MIN_AGE", "2"),
            stable: env_or("PROKOP_SING_BOX_START_STABLE_MIN_AGE", "8"),
            timeout: env_or("PROKOP_SING_BOX_START_VERIFY_TIMEOUT", "10"),
            pid_timeout: env_or("PROKOP_SING_BOX_RELOAD_PID_TIMEOUT", "15"),
            marker: env_or(
                "PROKOP_MANAGED_UPGRADE_SING_BOX_MARKER",
                "/tmp/prokop-managed-upgrade-sing-box",
            ),
            max_age: env_or(
                "PROKOP_MANAGED_UPGRADE_SING_BOX_MARKER_MAX_AGE_SECONDS",
                "120",
            ),
            cli_lock: false,
            sub_lock: false,
            lists_complete: true,
            watch_stop: false,
            prepared: env_or("PROKOP_SUBSCRIPTION_CACHES_PREPARED", "0"),
            no_refresh: env_or("PROKOP_SUBSCRIPTION_RUNTIME_NO_REFRESH", "0"),
            deferred: String::new(),
            restart_stage: String::new(),
            populate: env_or("PROKOP_NFT_POPULATE_ENABLED", "1"),
            rule_cache: false,
            cron_failed: false,
            initial: String::new(),
            tx: Transition::default(),
        })
    }
    fn c(&self, key: &str) -> &str {
        self.constants[key].as_str().unwrap_or_default()
    }
    fn cmd(&self, module: &str, args: &[&str]) -> Command {
        let mut cmd = self.router.module(module, args);
        cmd.envs(&self.vars)
            .env(
                "PROKOP_NFT_BATCH_FILE",
                self.tx.candidate.as_ref().map_or("", |t| &t.0),
            )
            .env("PROKOP_RULE_CONDITION_CACHE_ENABLED", bit(self.rule_cache));
        cmd
    }
    fn call(&self, module: &str, args: &[&str]) -> u8 {
        // Default paths already come from the shared runtime settings.
        // A staged nft transaction needs its own batch destination. Never
        // mutate the parent's environment or write a staged rule live.
        let local = matches!(
            module,
            STATE | UI | DNS | HEALTH | PRIORITY | FAILOVER | SUB | KS
        ) || matches!(module, NFT | SB) && self.tx.candidate.is_none();
        if local
            && env_or("PROKOP_NFT_BATCH_FILE", "").is_empty()
            && self.router.fixture(module, args).is_none()
        {
            return report(self.router.operation(module, args));
        }
        execute(&mut self.cmd(module, args))
    }
    fn ok(&self, module: &str, args: &[&str]) -> bool {
        self.call(module, args) == 0
    }
    fn cap(&self, module: &str, args: &[&str]) -> (u8, String) {
        match self.cmd(module, args).stderr(Stdio::inherit()).output() {
            Ok(out) => (
                out.status.code().unwrap_or(1) as u8,
                String::from_utf8_lossy(&out.stdout).into_owned(),
            ),
            Err(_) => (1, String::new()),
        }
    }
    fn out(&self, module: &str, args: &[&str]) -> String {
        match self.cap(module, args) {
            (0, out) => out,
            _ => String::new(),
        }
    }
    fn background(&self, module: &str, args: &[&str]) -> bool {
        spawn_background(&self.cmd(module, args))
    }
    fn acquire_cli(&mut self, mode: &str) -> bool {
        if lock::ancestor(&lock::owner(reload_dir()))
            || (mode == "stop" && env_or("PROKOP_RELOAD_LOCK_WAIVED", "") == "1")
        {
            return true;
        }
        let wait = env_or("PROKOP_CLI_RELOAD_LOCK_WAIT_SECONDS", "30");
        if self.ok(
            STATE,
            &[
                "acquire-runtime-dir-lock-wait",
                &reload_dir(),
                &my_pid(),
                &wait,
            ],
        ) {
            self.cli_lock = true;
            return true;
        }
        if mode == "stop" {
            log("warn",&format!("Prokop stop did not get the runtime lock within {wait} s; stopping without it, the work that holds it will not start the runtime again"));
            return true;
        }
        let action = if mode == "main" { "start" } else { mode };
        let msg=format!("Prokop {mode} refused: another start, stop, reload or update held the runtime lock for {wait} s; nothing was changed. Try again, or run {} {action}, which waits or queues it",service_init());
        log("error", &msg);
        eprintln!("{msg}");
        false
    }
    fn acquire_sub(&mut self) -> bool {
        self.ok(SUB, &["stop-deferred-bootstrap-worker"]);
        self.sub_lock = self.ok(
            STATE,
            &[
                "acquire-runtime-dir-lock-wait",
                &sub_lock(),
                &my_pid(),
                "300",
            ],
        );
        if !self.sub_lock {
            log(
                "fatal",
                "Subscription update is already running during startup. Aborted.",
            )
        }
        self.sub_lock
    }
    fn release_sub(&mut self) {
        if std::mem::take(&mut self.sub_lock) {
            self.ok(STATE, &["release-runtime-dir-lock", &sub_lock(), &my_pid()]);
        }
    }
    fn dispatch(&mut self, mode: &str, arg1: &str, arg2: &str) -> u8 {
        match mode {
            "main" | "start" => {
                let status = self.start();
                let failed_retry = status != 0
                    && read(retry_file())
                        .lines()
                        .any(|v| matches!(v, "reason=start_failed" | "reason=wan_retry_failed"));
                if (status == 0 || !stop_requested()) && !failed_retry {
                    self.ok(
                        HEALTH,
                        &[
                            "record",
                            "start",
                            if status == 0 { "success" } else { "failure" },
                        ],
                    );
                }
                if status == 0 {
                    self.confirm(&self.initial)
                }
                status
            }
            "stop" => self.stop(),
            "reload" => self.reload_tracked(arg1),
            "restart" => self.restart(),
            "dns-failover-apply" => self.dns_failover_apply(arg1),
            "refresh-rulesets-after-start" => {
                self.refresh_after_start();
                0
            }
            #[cfg(feature = "test-fixtures")]
            "ensure-secret-fixture" => {
                self.ensure_secret();
                0
            }
            "reload-reason-fixture" => {
                self.reload_reason_fixture(arg1, arg2);
                0
            }
            "enable" | "disable" => execute(&mut command(&service_init(), &[mode])),
            "dnsmasq-restore" | "restore-dnsmasq" => self.call(DNS, &["failsafe-restore"]),
            "selector-state-from-proxies-fixture"
            | "capture-selector-state"
            | "selector-capture-fixture"
            | "selector-saved-restore-fixture"
            | "selector-restore-pairs-fixture" => self.selector_action(mode, arg1, arg2),
            _ => {
                eprintln!("Usage: service/lifecycle <start|stop|reload|restart|main|enable|disable|dnsmasq-restore|uninstall> ...");
                1
            }
        }
    }
}
pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let mut service = Lifecycle::new(router)?;
    let mode = arg(args, 0);
    if matches!(mode, "start" | "main" | "stop" | "reload" | "restart")
        && !service.acquire_cli(mode)
    {
        return Ok(1);
    }
    let status = service.dispatch(mode, arg(args, 1), arg(args, 2));
    service.release_sub();
    if service.cli_lock {
        service.ok(
            STATE,
            &["release-runtime-dir-lock", &reload_dir(), &my_pid()],
        );
        if status == 0 && mode != "stop" && exists(pending()) {
            service.ok(
                STATE,
                &[
                    "run-pending-reload-if-requested",
                    &pending(),
                    &service_init(),
                ],
            );
        }
    }
    Ok(status)
}
