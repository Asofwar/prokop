//! LuCI service and latency jobs. Keep the existing JSON/CLI boundary.
pub(super) mod actions;
mod capabilities;
pub(super) mod jobs;
pub(super) mod status;
use super::*;
use jobs::*;

const KINDS: [&str; 4] = ["service", "latency", "component", "subscription"];
const SERVICE: usize = 0;
const LATENCY: usize = 1;
const COMPONENT: usize = 2;
const UI: &str = "service/ui";
const STATE: &str = "service/state";

struct Ui<'a> {
    router: &'a Router,
    root: PathBuf,
    dirs: [PathBuf; 4],
}
fn directory(name: &str, base: &Path, file: &str) -> PathBuf {
    env_or(name, &base.join(file).to_string_lossy()).into()
}
fn ui_pending() -> String {
    env_or(
        "PROKOP_PENDING_RELOAD_FILE",
        "/var/run/prokop/reload.pending",
    )
}
fn explicit() -> String {
    runtime_file("PROKOP_EXPLICIT_START_FILE", "start.explicit")
}
pub(super) fn number(s: &str) -> i64 {
    s.parse().unwrap_or_default()
}
fn truth(s: &str) -> bool {
    matches!(s, "1" | "true")
}
pub(super) fn seconds() -> i64 {
    now().as_secs() as i64
}
fn valid_action(s: &str) -> bool {
    matches!(s, "start" | "restart" | "stop" | "reload")
}
fn valid_test(s: &str) -> bool {
    matches!(s, "group" | "proxy" | "proxy_list")
}
pub(super) fn response(ok: bool, id: &str, message: &str, reason: &str) -> u8 {
    let mut v = json!({"success":ok,"job_id":id,"message":message});
    if !ok {
        v["reason"] = default_reason(reason).into()
    }
    println!("{}", json_text(&v));
    u8::from(!ok)
}
pub(super) fn error(message: &str, reason: &str) -> u8 {
    response(false, "", message, reason)
}
fn default_reason(s: &str) -> &str {
    if s.is_empty() {
        "failure"
    } else {
        s
    }
}
fn status_text(running: bool, enabled: bool) -> &'static str {
    match (running, enabled) {
        (true, true) => "running & enabled",
        (true, false) => "running but disabled",
        (false, true) => "stopped but enabled",
        (false, false) => "stopped & disabled",
    }
}
impl<'a> Ui<'a> {
    fn new(router: &'a Router) -> Self {
        let root = PathBuf::from(env_or("PROKOP_UI_STATE_DIR", "/var/run/prokop/ui-state"));
        let dirs = [
            directory("PROKOP_UI_SERVICE_ACTION_DIR", &root, "service-actions"),
            directory("PROKOP_UI_LATENCY_ACTION_DIR", &root, "latency-actions"),
            env_or(
                "PROKOP_UI_COMPONENT_ACTION_DIR",
                &env_or("UPDATES_JOB_DIR", "/var/run/prokop/component-actions"),
            )
            .into(),
            env_or(
                "PROKOP_UI_SUBSCRIPTION_ACTION_DIR",
                &env_or(
                    "PROKOP_SUBSCRIPTION_UPDATE_JOB_DIR",
                    "/var/run/prokop/subscription-update-jobs",
                ),
            )
            .into(),
        ];
        Self { router, root, dirs }
    }
    fn ensure(&self) {
        let _ = fs::create_dir_all(&self.root);
        for path in &self.dirs {
            let _ = fs::create_dir_all(path);
        }
    }
    fn module(&self, module: &str, args: &[&str]) -> Command {
        self.router.module(module, args)
    }
    fn state(&self, args: &[&str]) -> bool {
        self.router.invoke(STATE, args) == 0
    }
    fn path(&self, kind: usize, id: &str) -> Option<PathBuf> {
        valid_id(id).then(|| self.dirs[kind].join(format!("{id}.json")))
    }
    fn dispatch(&self, args: &[&str]) -> u8 {
        let [op, a, b, c, d, e, f] = std::array::from_fn(|i| arg(args, i));
        let result = match op {
            "ui-state-json" => status::from_args(args),
            "get-ui-capabilities" => self.capabilities(self.component_running("sing_box")),
            "get-ui-state" => self.current(),
            "service-status-text" => {
                println!("{}", status_text(truth(a), truth(b)));
                return 0;
            }
            "action-start-response" => {
                response(truth(a), b, c, d);
                return 0;
            }
            "service-action-valid" => return u8::from(!valid_action(a)),
            "latency-type-valid" => return u8::from(!valid_test(a)),
            "service-action-expected-running" if valid_action(a) => {
                println!("{}", bit(a != "stop"));
                return 0;
            }
            "running-service-action" => service_job(a, b, number(c)),
            "running-latency-action" => latency_job(a, b, c, number(d), false),
            "set-running-job-pid" => {
                let mut v = object(a);
                if v["running"] == true {
                    v["pid"] = b.into()
                }
                v
            }
            "finished-action-state" => finished(Path::new(a), truth(b), c, d, number(e), f),
            "stale-action-state" => stale(object(a), b, number(c)),
            "ack-action-state" => ack(object(a), number(b)),
            "action-ack-expired" => {
                return u8::from(!expired(&read_json(a), decimal(b), decimal(c)))
            }
            "json-file-field" => {
                let value = read_json(a);
                println!(
                    "{}",
                    if value[b].is_null() {
                        c.into()
                    } else {
                        text(&value[b])
                    }
                );
                return 0;
            }
            "job-state-path" if valid_id(b) => {
                println!("{a}/{b}.json");
                return 0;
            }
            "job-refresh-plan" => {
                println!("{}", refresh_plan(&read_json(a), number(b), number(c)));
                return 0;
            }
            "active-service-action" => {
                let active = if args.len() > 1 {
                    active_at(if a.is_empty() {
                        &self.dirs[SERVICE]
                    } else {
                        Path::new(a)
                    })
                } else {
                    active(&self.scan()["service"])
                };
                if active.is_empty() {
                    return 1;
                }
                println!("{active}");
                return 0;
            }
            "component-action-running-for" => return u8::from(!self.component_running(a)),
            "service-action-begin-if-idle" => {
                return match self.begin(a, field_or(args, 2, "ui")) {
                    Ok(job) => {
                        println!("{job}");
                        0
                    }
                    Err(code) => code,
                }
            }
            "service-action-update-pid" => {
                return u8::from(!self.path(SERVICE, a).is_some_and(|p| set_pid(&p, b)))
            }
            "service-action-deferred" => return u8::from(!self.defer(a)),
            "service-action-finish" => {
                return u8::from(
                    !self
                        .path(SERVICE, a)
                        .is_some_and(|p| p.exists() && finish(&p, truth(b), c, d, "")),
                )
            }
            "latency-progress-state" => return u8::from(!self.progress(a, b, c, d)),
            "service-action-finish-after-command" => {
                self.after(a, b, number(c), true, "");
                return 0;
            }
            "service-action-wait-worker" => {
                if valid_action(b) && self.path(SERVICE, c).as_deref() == Some(Path::new(a)) {
                    self.wait_for(Path::new(a), b);
                }
                return 0;
            }
            "service-action-worker" => {
                self.worker(Path::new(a), b, c, d);
                return 0;
            }
            "service-action-async" => return self.start_async(a),
            "service-action-status" => return self.status(SERVICE, a),
            "latency-worker" => {
                self.latency_worker(Path::new(a), b, c, d);
                return 0;
            }
            "latency-test-async" => return self.latency_async(a, b, c, d),
            "latency-test-status" => return self.status(LATENCY, a),
            "action-ack" => return self.ack(a, b),
            "cleanup-action-dir-fixture" => {
                scan_dir(Path::new(a), None);
                return 0;
            }
            "job-state-path" | "service-action-expected-running" => return 1,
            _ => {
                eprintln!("Usage: service/ui <operation> ...");
                return 1;
            }
        };
        println!("{}", json_text(&result));
        0
    }
}

pub(super) fn job_result(router: &Router, args: &[&str]) -> String {
    router.text(UI, args, || {
        let ui = Ui::new(router);
        match args {
            ["service-action-begin-if-idle", action, source] => {
                ui.begin(action, source).unwrap_or_default()
            }
            ["active-service-action"] => active(&ui.scan()["service"]),
            _ => String::new(),
        }
    })
}

pub(super) fn current(router: &Router) -> Value {
    router.query(UI, &["get-ui-state"], || Ui::new(router).current())
}

pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    Ok(Ui::new(router).dispatch(args))
}
