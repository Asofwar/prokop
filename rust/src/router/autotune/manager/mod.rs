//! Autotune CLI. The worker lock covers one job. Short state transactions
//! reread the latest data and never hold that lock during a network probe.
use super::*;
mod action;
mod config;
mod decision;
#[cfg(feature = "test-fixtures")]
pub(in crate::router) mod fixtures;
mod jobs;
mod lists;
mod manual;
mod observation;
mod run;
mod state;
mod status;
use state::recorded;
const RETRY: u64 = 900;
fn error(why: &str) -> Value {
    result("failed", why)
}
fn sections() -> Option<Vec<Value>> {
    Some(routing::config::parse(&snapshots::store::config()?))
}
fn resolver(t: &Value, sections: &[Value]) -> Option<String> {
    let ip = t.s("resolver");
    if !ip.is_empty() {
        return Some(ip);
    }
    let s = routing::config::settings(sections);
    for key in ["bootstrap_dns_server", "dns_server"] {
        for v in routing::list(&s[key]) {
            let ip = text(v);
            if probe::ipv4(ip.trim()) {
                return Some(ip.trim().into());
            }
        }
    }
    None
}
fn update(v: &mut Value, fields: Value) {
    if let Value::Object(fields) = fields {
        for (k, x) in fields {
            v[k] = x;
        }
    }
}
fn names(v: &Value) -> Vec<String> {
    v.as_object()
        .into_iter()
        .flat_map(|m| m.keys())
        .cloned()
        .collect()
}
fn check_reason(v: &Value) -> String {
    if v.s("reason").is_empty() {
        v.s("status")
    } else {
        v.s("reason")
    }
}
fn valid_candidate(id: &str) -> bool {
    policy::valid_id(id) && id.bytes().all(|c| !c.is_ascii_uppercase())
}
fn applying(s: &Value) -> bool {
    matches!(
        s["phase"].as_str(),
        Some("checking" | "applying" | "verifying" | "rolling_back")
    )
}
fn ready() -> bool {
    cache::private_dir(&guard::dir()).is_ok()
}
fn worker_lock() -> Option<fs::File> {
    file_lock(&guard::dir().join("worker.lock"), 0)
        .ok()
        .flatten()
}
fn observing(s: &Value) -> bool {
    s["observation"]["status"] == "observing"
}
fn apply_file() -> PathBuf {
    env_or(
        "PROKOP_AUTOTUNE_APPLY_STATE",
        "/etc/prokop/autotune-apply.json",
    )
    .into()
}
struct Manager<'a> {
    router: &'a Router,
    interrupt: Option<Interrupt>,
}
impl Manager<'_> {
    fn cancelled(&self) -> bool {
        self.interrupt.as_ref().is_some_and(Interrupt::stopped)
    }
    fn history(&self, kind: &str, status: &str, trigger: &str, candidate: &str) {
        self.router.check(
            "diagnostics/health",
            &["record", kind, status, trigger, candidate],
        );
    }
    fn apply(&self, args: &[&str]) -> Value {
        // Keep mutating actions in their own process. Their PID is
        // recorded in the transaction lock and in the recovery journal.
        let r = if matches!(arg(args, 0), "status" | "plan")
            && self.router.fixture("autotune/apply", args).is_none()
        {
            super::apply::preview(self.router, args)
        } else {
            tool(&mut self.router.module("autotune/apply", args))
        };
        if r.is_object() {
            r
        } else {
            Value::Null
        }
    }
    fn blocker(&self, applying: bool) -> Option<String> {
        let s = self.apply(&["status"]);
        let why = if !s.is_object() {
            "apply_status_unavailable"
        } else if applying && s["service_stopped"] == true {
            "service_stopped"
        } else if s["runtime_guard"] == true {
            "runtime_guard_active"
        } else if !s.items("guards").is_empty() {
            "dpi_guard_present"
        } else if s.on("snapshot_operation") {
            "snapshot_operation_active"
        } else if !s.s("service_action").is_empty() {
            return Some(s.s("service_action"));
        } else if s.on("autotune_lock_held") {
            "autotune_in_progress"
        } else if s["state"].is_object() && s["resolved"] == false {
            "apply_unresolved"
        } else if clock_bad() {
            "clock_unsynced"
        } else {
            return None;
        };
        Some(why.into())
    }
    fn dispatch(&self, args: &[&str]) -> Result<Value> {
        let mode = arg(args, 0);
        let a = arg(args, 1);
        let b = arg(args, 2);
        Ok(match mode{
            "status"=>self.status(),
            "target"=>self.target(a),
            "groups"=>self.groups()?,
            "policy-set"=>self.policy_set(a,b),
            "target-set"=>self.target_set(args),
            "target-remove"=>self.target_remove(a),
            "list-domains"=>lists::show(a),
            "cron-sync"=>config::sync(),
            "cron-remove"=>config::cron(false),
            "run"=>self.run(a,"manual"),
            "if-due"=>self.due(),
            "apply"=>self.manual(a,""),
            "rollback"=>self.rollback(),
            "run-async"|"apply-async"=>self.start_job(mode=="apply-async",a),
            "run-job"|"apply-job"=>self.job(a,b,mode=="apply-job"),
            "run-status"=>self.job_status(a),
            _=>return Err(invalid("Usage: autotune/manager <status|target|groups|policy-set|target-set|target-remove|list-domains|run|apply|if-due|run-async|apply-async|run-status|rollback|cron-sync|cron-remove>"))
        })
    }
}
pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let interrupt = matches!(
        arg(args, 0),
        "run" | "if-due" | "apply" | "run-job" | "apply-job"
    )
    .then(Interrupt::new)
    .transpose()?;
    let v = Manager { router, interrupt }.dispatch(args)?;
    println!("{}", json_text(&v));
    Ok(u8::from(v["status"] != "ok"))
}
