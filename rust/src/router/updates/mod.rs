//! Updates run outside the service lock during downloads. Only publication
//! and service changes take the reload lock. All callers, including cron
//! and LuCI, report the same status and share the same ownership checks.
mod checks;
pub(super) use checks::normalize;
mod cron;
mod jobs;
mod lists;
pub(super) use lists::running as list_running;
mod subscription;
use super::*;
use ui::{number, seconds};

const STATE: &str = "service/state";
const MODULE: &str = "components/updates";
const SUBS: &str = "subscription/cache";
const RUNTIME: &str = "singbox/runtime";

fn show(v: &Value) {
    println!("{}", json_text(v));
}
fn paused() -> bool {
    stop_requested() || !exists(runtime_file("PROKOP_EXPLICIT_START_FILE", "start.explicit"))
}
fn bin() -> String {
    env_or("PROKOP_BIN", "/usr/bin/prokop")
}
fn snapshot(router: &Router, fixture: &str) -> Result<Value> {
    router.data("network", json!({"updates":true,"fixture":fixture}))
}
fn module(router: &Router, name: &str, args: &[&str]) -> Command {
    router.subcommand(name, args, router.installed())
}
fn state(router: &Router, args: &[&str]) -> bool {
    silent(&mut module(router, STATE, args))
}
struct Held<'a> {
    router: &'a Router,
    dir: String,
}
impl<'a> Held<'a> {
    fn acquire(router: &'a Router, dir: &str, wait: Option<u64>) -> Option<Self> {
        let action = if wait.is_some() {
            "acquire-runtime-dir-lock-wait"
        } else {
            "acquire-runtime-dir-lock"
        };
        state(
            router,
            &[action, dir, &my_pid(), &wait.unwrap_or(300).to_string()],
        )
        .then(|| Self {
            router,
            dir: dir.to_owned(),
        })
    }
}
impl Drop for Held<'_> {
    fn drop(&mut self) {
        state(
            self.router,
            &["release-runtime-dir-lock", &self.dir, &my_pid()],
        );
    }
}
fn output_object(data: &str) -> Option<Value> {
    let parse = |s: &str| {
        serde_json::from_str::<Value>(s)
            .ok()
            .filter(Value::is_object)
    };
    parse(data).or_else(|| data.lines().rev().find_map(|s| parse(&s[s.find('{')?..])))
}
fn subcommand(router: &Router, args: &[&str]) -> Command {
    let mut cmd = module(router, SUBS, args);
    cmd.envs(singbox::cache_env(router));
    cmd
}

pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let (mode, params) = args.split_first().ok_or_else(failed)?;
    let a = |i| arg(params, i);
    match *mode {
        "json-length" | "file-first-line" => return subscriptions::action(router, args),
        "stdin-first-ipv4-line" => {
            if let Some(line) = input()
                .split('\n')
                .find(|s| s.split_once('.').is_some_and(|(k, _)| decimal(k).is_some()))
            {
                println!("{line}");
            }
        }
        "job-pid" => {
            let job = read_json(a(0));
            if !job["pid"].is_null() {
                println!("{}", job.s("pid"));
            }
        }
        "subscription-update" | "subscription-update-if-due" => {
            return subscription::run(router, *mode == "subscription-update", a(0), a(1))
        }
        "schedule-automatic-latency-test" => subscription::schedule(a(0))?,
        "component-updates-if-due" => return checks::scheduled(router),
        "component-update-check-cache" => checks::print(router),
        "subscription-job-state-path"
        | "subscription-job-json-response"
        | "subscription-running-job-state"
        | "subscription-job-refresh-plan"
        | "subscription-finished-job-state"
        | "subscription-stale-job-state"
        | "subscription-status-error"
        | "subscription-cleanup-jobs"
        | "subscription-update-worker"
        | "subscription-update-async"
        | "subscription-update-status"
        | "component-action-worker"
        | "component-action-async"
        | "component-action-status" => return jobs::action(router, mode, params),
        "builtin-subnet-urls"
        | "safe-remote-source-identity"
        | "jsdelivr-fallback-url"
        | "github-raw-fallback-url"
        | "validate-list-download"
        | "list-update"
        | "list-update-status"
        | "list-update-async"
        | "list-update-if-due"
        | "list-update-after-start"
        | "finish-list-update-fixture"
        | "restore-list-cache"
        | "prepare-list-cache"
        | "list-cache-valid"
        | "list-cache-capacity"
        | "runtime-list-cache-active"
        | "commit-runtime-list-generation"
        | "persist-list-cache"
        | "download-list-file"
        | "list-dns-probe"
        | "apply-list-cache"
        | "invalidate-list-cache"
        | "stop-list-update" => return lists::action(router, mode, params),
        _ => return cron::action(router, mode, params),
    }
    Ok(0)
}
