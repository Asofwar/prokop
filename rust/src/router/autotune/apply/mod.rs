//! An apply changes one TCP/443 profile. Configuration, runtime and the
//! path of the measured traffic must all agree before it can be confirmed.
use super::*;
use isolation::{
    state::{listing, table, table_state},
    Trial, FIRST, LAST, PORTS, TABLE, VERIFY,
};
use snapshots::{
    protect::{finished, unresolved as undecided},
    store::{self, hash, valid_hash},
};
mod commit;
mod control;
mod observe;
mod path;
mod plan;
mod record;
mod rollback;
mod verify;
use plan::{normalize, validate_plan};
use record::{fingerprint, finish, record, save};
const PENDING: &str = "observation_pending";
fn error(reason: &str) -> Value {
    result("failed", reason)
}
fn failure(phase: &Value, reason: &str) -> Value {
    json!({"status":"failed","reason":reason,"phase":phase})
}
fn reason(v: &Value) -> String {
    if v.s("reason").is_empty() {
        v.s("status")
    } else {
        v.s("reason")
    }
}
fn summary(r: &Value) -> Value {
    json!({"status":r["status"],"reason":r["reason"],"guard":r["guard"]})
}
fn traffic_clock(t: &Value) -> bool {
    t.items("probes")
        .iter()
        .any(|p| p["class"] == "clock_problem")
}
fn failures(v: &Value) -> Vec<String> {
    v.items("checks")
        .iter()
        .filter(|c| !c.on("ok"))
        .map(|c| c.s("name"))
        .collect()
}
fn edited(d: &Value) -> bool {
    d["diagnosis"] == "superseded" && d.on("candidate_in_effect")
}
fn id_matches(s: &Value, id: u64) -> bool {
    !s.on("unreadable") && s["mutation"].is_object() && s["started_at"] == id
}

struct Apply<'a> {
    net: Trial<'a>,
    lock: Option<guard::Lease>,
}
impl<'a> std::ops::Deref for Apply<'a> {
    type Target = Trial<'a>;
    fn deref(&self) -> &Self::Target {
        &self.net
    }
}
impl Apply<'_> {
    fn snapshots(&self, args: &[&str]) -> Value {
        // Do not propagate a terminal interrupt into the write/restore
        // window. The outer command checks cancellation after it returns.
        let command = self.router.module("config/snapshots", args);
        let r = tool(
            Command::new("setsid")
                .arg(command.get_program())
                .args(command.get_args()),
        );
        if r.is_object() {
            r
        } else {
            error("snapshot_tool_failed")
        }
    }
    fn service_action(&self) -> Option<&'static str> {
        (lock::busy(reload_dir()) || list_running(self.router))
            .then_some("service_action_in_progress")
    }
    fn stopped(&self) -> bool {
        stop_requested()
            || (!exists(runtime_file("PROKOP_EXPLICIT_START_FILE", "start.explicit"))
                && table_state(&self.prod) == "absent")
    }
    fn runtime_guard(&self) -> bool {
        table_state(&format!("{}DpiGuard", self.prod)) != "absent"
            || quiet(
                "nft",
                &[
                    "list",
                    "chain",
                    "inet",
                    &self.prod,
                    "prokop_transition_guard",
                ],
            )
    }
    fn remove_verify(&self) -> bool {
        if table_state(VERIFY) == "absent" {
            return true;
        }
        quiet("nft", &["delete", "table", "inet", VERIFY]);
        table_state(VERIFY) == "absent"
    }
    fn locked(&self, args: &[&str], started: Option<u64>) -> Value {
        match arg(args, 0) {
            "apply" => self.commit(
                &read_json(arg(args, 1)),
                arg(args, 2),
                arg(args, 3) == "observed",
            ),
            "observe" | "confirm" => {
                self.observe(started.unwrap_or_default(), args[0] == "confirm")
            }
            _ => self.rollback(started),
        }
    }
    fn execute(&mut self, args: &[&str]) -> Result<Value> {
        let mode = arg(args, 0);
        let a = arg(args, 1);
        let b = arg(args, 2);
        let r = match mode {
            "plan" => self.plan(&read_json(a), b),
            "verify" => {
                let p = read_json(a);
                if !p["owner"]["section"].is_string() {
                    return Ok(error("invalid_plan"));
                }
                let opt = if b == "current" || p.s("proposed_strategy").is_empty() {
                    p.s("current_strategy")
                } else {
                    p.s("proposed_strategy")
                };
                let mut v = self.verify(&p, &opt, arg(args, 3) == "traffic");
                if !v.on("ok") && !v.on("interrupted") {
                    self.settle(&p, &mut v["traffic"]);
                }
                v["status"] = if v.on("ok") { "verified" } else { "failed" }.into();
                v
            }
            "status" => self.status(),
            "path" => self.path(a),
            "apply" | "rollback" | "observe" | "confirm" => {
                let observed = match mode {
                    "observe" | "confirm" => Some(a),
                    "rollback" if a == "observation" => Some(b),
                    "rollback" if args.len() > 1 => return Ok(error("invalid_arguments")),
                    _ => None,
                };
                let started = observed
                    .filter(|s| s.len() <= 12 && !s.starts_with('0'))
                    .and_then(decimal);
                if observed.is_some() && started.is_none() {
                    return Ok(error("invalid_apply_id"));
                }
                self.lock = match guard::acquire(self.router, false) {
                    Ok(l) => Some(l),
                    Err(e) => return Ok(guard::refusal(e)),
                };
                self.locked(args, started)
            }
            _ => return Err(invalid(
                "Usage: autotune/apply <plan|apply|verify|rollback|observe|confirm|status|path>",
            )),
        };
        Ok(r)
    }
}
fn operation(router: &Router) -> Result<Apply<'_>> {
    Ok(Apply {
        net: Trial::new(router)?,
        lock: None,
    })
}
pub(super) fn preview(router: &Router, args: &[&str]) -> Value {
    operation(router)
        .and_then(|mut op| op.execute(args))
        .unwrap_or_default()
}
pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let mut op = operation(router)?;
    let v = op.execute(args)?;
    let state = v["status"].as_str().unwrap_or_default();
    let ok = match args[0] {
        "status" => true,
        "plan" => matches!(state, "ready" | "no_change_required"),
        "apply" => matches!(state, "applied" | "no_change_required"),
        "observe" => {
            op.lock.is_some() && matches!(state, "ok" | "failed" | "inconclusive" | "ended")
        }
        "verify" => v.on("ok"),
        "path" => state == "observed",
        "confirm" => state == "confirmed",
        _ => state == "rolled_back",
    };
    println!("{}", json_text(&v));
    Ok(u8::from(!ok))
}
