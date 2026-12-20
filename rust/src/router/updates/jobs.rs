use super::*;
use ui::jobs::{alive, grace, job_id, refresh_plan, stale, valid_id};

pub(super) fn component_dir() -> PathBuf {
    env_or(
        "UPDATES_JOB_DIR",
        &env_or(
            "PROKOP_UI_COMPONENT_ACTION_DIR",
            "/var/run/prokop/component-actions",
        ),
    )
    .into()
}
fn last_line(text: &str, fallback: &str) -> String {
    text.split('\n')
        .rev()
        .find(|s| !s.trim().is_empty())
        .unwrap_or(fallback)
        .chars()
        .take(240)
        .collect()
}
fn subscription(section: &str, index: &str, started: i64) -> Value {
    json!({"success":true,"running":true,"kind":"subscription","message":"Subscription update is running",
        "section":section,"source_index":index,"pid":null,"started_at":started,"updated_at":null,"exit_code":null})
}
fn component(name: &str, action: &str, started: i64) -> Value {
    json!({"success":true,"running":true,"kind":"component","component":name,"action":action,
        "message":"Component action is running","pid":null,"started_at":started,"updated_at":null,
        "current_version":"","latest_version":"","changed":0,"status":"","exit_code":null})
}
fn finished(started: &Value, ok: bool, message: &str, code: i64, now: i64) -> Value {
    let mut v = subscription(
        &started.s("section"),
        &started.s("source_index"),
        number(&started.s("started_at")),
    );
    v["success"] = ok.into();
    v["message"] = message.into();
    v["running"] = false.into();
    v["exit_code"] = code.into();
    v["updated_at"] = now.into();
    if !ok {
        v["reason"] = if code == 2 { "busy" } else { "failure" }.into();
    }
    v
}
fn abandoned(job: &Value, now: i64) -> Value {
    if job["kind"] == "component" {
        let mut v = stale(
            job.clone(),
            "Component action job is stale or the worker process exited unexpectedly",
            now,
        );
        v["changed"] = 0.into();
        v["status"] = "".into();
        v
    } else {
        stale(
            subscription(
                &job.s("section"),
                &job.s("source_index"),
                number(&job.s("started_at")),
            ),
            "Subscription update worker exited unexpectedly",
            now,
        )
    }
}
fn status_error(is_component: bool, message: &str, reason: &str) -> u8 {
    let mut value = json!({"success":false,"running":false,"message":message,
        "reason":if reason.is_empty(){"failure"}else{reason},"exit_code":null});
    if is_component {
        value["kind"] = "component".into();
        value["component"] = "unknown".into();
        value["action"] = "status".into();
        value["changed"] = 0.into();
        for key in ["current_version", "latest_version", "status"] {
            value[key] = "".into();
        }
    }
    show(&value);
    1
}
fn progress(job: &mut Value, path: &Path) {
    if let Some(v) = ui::status::component_progress(&read_json(path.with_extension("progress"))) {
        job["progress"] = v;
    }
}
struct Queue {
    dir: PathBuf,
    component: bool,
    grace: i64,
    finished: u64,
    orphan: u64,
}
impl Queue {
    fn new(component: bool) -> Self {
        let ttl = |key: &str| {
            let prefix = if component {
                "UPDATES_JOB"
            } else {
                "PROKOP_SUBSCRIPTION_UPDATE_JOB"
            };
            number_env(&format!("{prefix}_{key}_TTL_MINUTES"), 60).saturating_mul(60)
        };
        let grace = number_env("PROKOP_UI_ACTION_STALE_GRACE_SECONDS", 15);
        Self {
            component,
            dir: if component {
                component_dir()
            } else {
                env_or(
                    "PROKOP_SUBSCRIPTION_UPDATE_JOB_DIR",
                    "/var/run/prokop/subscription-update-jobs",
                )
                .into()
            },
            grace: if component {
                number_env("UPDATES_JOB_STALE_GRACE_SECONDS", grace)
            } else {
                grace
            } as i64,
            finished: ttl("FINISHED"),
            orphan: ttl("ORPHAN_OUTPUT"),
        }
    }
    fn read(&self, path: &Path) -> Value {
        let mut v = read_json(path);
        if v["running"] != true || grace(&v, seconds(), self.grace) || alive(&v) {
            return v;
        }
        if decimal(&v.s("pid")).is_some() {
            pause();
        }
        let latest = read_json(path);
        if latest != v || alive(&latest) {
            return latest;
        }
        if self.component {
            v["kind"] = "component".into();
        }
        let result = abandoned(&v, seconds());
        let _ = private_json(path, &result);
        result
    }
    fn clean(&self) {
        let time = now();
        for entry in fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let Ok(info) = entry.metadata() else {
                continue;
            };
            if !info.is_file() {
                continue;
            }
            let age = info
                .modified()
                .ok()
                .and_then(|v| v.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |v| time.saturating_sub(v).as_secs());
            let file = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.ends_with(".out") || name.ends_with(".out.json") || name.ends_with(".progress")
            {
                let Some((id, _)) = name.rsplit_once('.') else {
                    continue;
                };
                let state = self
                    .dir
                    .join(format!("{}.json", id.strip_suffix(".out").unwrap_or(id)));
                if (self.component || age > self.orphan) && read_json(state)["running"] != true {
                    remove_file(file);
                }
            } else if name.ends_with(".json") {
                if self.component || age > self.finished {
                    let v = if self.component {
                        self.read(&file)
                    } else {
                        read_json(&file)
                    };
                    if age > self.finished && v["running"] != true {
                        for ext in ["json", "out", "out.json", "progress"] {
                            remove_file(file.with_extension(ext));
                        }
                    }
                }
            } else if self.component
                && age > 600
                && (name.contains(".json.") || name.contains(".progress."))
            {
                remove_file(file);
            }
        }
    }
    fn status(&self, id: &str) -> u8 {
        let _ = fs::create_dir_all(&self.dir);
        self.clean();
        if !valid_id(id) {
            return status_error(
                self.component,
                if self.component {
                    "Invalid component action job id"
                } else {
                    "Invalid subscription update job id"
                },
                "invalid_input",
            );
        }
        let file = self.dir.join(format!("{id}.json"));
        if !file.is_file() {
            return status_error(
                self.component,
                if self.component {
                    "Component action job was not found"
                } else {
                    "Subscription update job was not found"
                },
                "not_found",
            );
        }
        let mut v = self.read(&file);
        if self.component && v.is_object() {
            if v["running"] == true {
                progress(&mut v, &file);
            }
            v["now"] = seconds().into();
            show(&v);
        } else {
            print!("{}", read(file));
        }
        0
    }
    fn worker(&self, router: &Router, args: &[&str]) -> Result<u8> {
        let a = |i| arg(args, i);
        let path = Path::new(a(0));
        let name = checks::normalize(a(2));
        let mut cmd = if self.component {
            let mut cmd = checks::command_for(router, name, a(3), Some(a(4)));
            cmd.env(
                "PROKOP_COMPONENT_ACTION_PROGRESS_FILE",
                path.with_extension("progress"),
            );
            cmd
        } else {
            command(&bin(), &["subscription_update", a(2), a(3)])
        };
        let status = redirected(&mut cmd, a(1)).unwrap_or(1);
        let text = read(a(1));
        let value = if self.component {
            let mut v = if let Some(v) = output_object(&text) {
                v
            } else {
                json!({"success":false,"component":name,"action":a(3),"message":last_line(&text,"Failed to execute"),
                    "reason":"failure","current_version":"","latest_version":"","changed":0,"status":""})
            };
            v["running"] = false.into();
            v["kind"] = "component".into();
            v["exit_code"] = status.into();
            v["updated_at"] = seconds().into();
            progress(&mut v, path);
            checks::after(router, &v);
            v
        } else {
            let msg = last_line(
                &text,
                if status == 0 {
                    "Subscription update completed"
                } else {
                    "Subscription update failed"
                },
            );
            finished(
                &read_json(path),
                status == 0,
                &msg,
                status.into(),
                seconds(),
            )
        };
        private_json(path, &value)?;
        remove_file(a(1));
        if self.component {
            remove_file(path.with_extension("progress"));
            remove_file(format!("{}.json", a(1)));
        }
        Ok(0)
    }
}

fn release(name: &str, action: &str, version: &str) -> bool {
    let core = name == "sing_box" && action == "install_version";
    if version.is_empty() {
        return !core;
    }
    if core {
        let text = version.strip_prefix('v').unwrap_or(version);
        version.len() <= 100
            && text.as_bytes().first().is_some_and(u8::is_ascii_digit)
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    } else {
        name == "prokop"
            && action == "install"
            && version.split('.').count() == 3
            && version.split('.').all(|s| decimal(s).is_some())
    }
}
impl Queue {
    fn start(&self, router: &Router, args: &[&str]) -> Result<u8> {
        let a = |i| arg(args, i);
        let (kind, name, initial, worker, message) = if self.component {
            let name = checks::normalize(a(0));
            if !release(name, a(1), a(2)) {
                return Ok(ui::error("Invalid release selection", "invalid_input"));
            }
            let catalog = router.data("catalog", json!({}))?;
            if !catalog.items(name).iter().any(|v| v == a(1)) {
                return Ok(ui::error("Unknown component action", "invalid_input"));
            }
            if lock::busy(runtime_file("UPDATES_LOCK_DIR", "component-action.lock")) {
                return Ok(ui::error(
                    "Another component action is already running",
                    "busy",
                ));
            }
            (
                "component action",
                name,
                component(name, a(1), seconds()),
                "component-action-worker",
                "Component action started",
            )
        } else {
            if !silent(&mut subcommand(router, &["ensure-runtime-dirs"])) {
                return Ok(ui::error(
                    "Failed to create subscription update state directory",
                    "failure",
                ));
            }
            (
                "subscription update",
                a(0),
                subscription(a(0), a(1), seconds()),
                "subscription-update-worker",
                "Subscription update started",
            )
        };
        if fs::create_dir_all(&self.dir).is_err() {
            return Ok(ui::error(
                &format!("Failed to create {kind} state directory"),
                "failure",
            ));
        }
        self.clean();
        let id = job_id();
        let path = self.dir.join(format!("{id}.json"));
        if private_json(&path, &initial).is_err() {
            return Ok(ui::error(
                &format!("Failed to write {kind} state"),
                "failure",
            ));
        }
        let file = path.to_string_lossy();
        let out = path.with_extension("out");
        let out = out.to_string_lossy();
        let mut cmd = module(router, MODULE, &[worker, &file, &out, name, a(1)]);
        if self.component {
            cmd.arg(a(2))
                .env("UPDATES_JOB_DIR", &self.dir)
                .env("PROKOP_UI_COMPONENT_ACTION_TRACKED", "1");
        } else {
            cmd.envs(singbox::cache_env(router))
                .env("PROKOP_SUBSCRIPTION_UPDATE_JOB_DIR", &self.dir);
        }
        cmd.env("PROKOP_BIN", bin())
            .env("PROKOP_SERVICE_INIT", service_init())
            .env("PROKOP_LIB", router.modules())
            .env("PROKOP_CONFIG_NAME", uci::package());
        if !ui::actions::launch(&path, &cmd) {
            remove_file(path);
            return Ok(ui::error(
                &format!("Failed to write {kind} worker pid"),
                "failure",
            ));
        }
        Ok(ui::response(true, &id, message, ""))
    }
}
pub(super) fn action(router: &Router, mode: &str, args: &[&str]) -> Result<u8> {
    let queue = Queue::new(mode.starts_with("component-"));
    let a = |i| arg(args, i);
    match mode {
        "subscription-job-state-path" => {
            require(valid_id(a(1)))?;
            println!("{}/{}.json", a(0), a(1));
        }
        "subscription-job-json-response" => {
            ui::response(yes(a(0)), a(1), a(2), a(3));
        }
        "subscription-running-job-state" => show(&subscription(a(0), a(1), number(a(2)))),
        "subscription-job-refresh-plan" => println!(
            "{}",
            refresh_plan(&read_json(a(0)), number(a(1)), number(a(2)))
        ),
        "subscription-finished-job-state" => show(&finished(
            &subscription(a(4), a(5), number(a(6))),
            yes(a(0)),
            a(1),
            number(a(2)),
            number(a(3)),
        )),
        "subscription-stale-job-state" => show(&abandoned(
            &subscription(a(1), a(2), number(a(3))),
            number(a(0)),
        )),
        "subscription-status-error" => {
            status_error(false, a(0), a(1));
        }
        "subscription-cleanup-jobs" => {
            fs::create_dir_all(&queue.dir)?;
            queue.clean();
        }
        "component-action-status" | "subscription-update-status" => return Ok(queue.status(a(0))),
        "component-action-async" | "subscription-update-async" => return queue.start(router, args),
        _ => return queue.worker(router, args),
    }
    Ok(0)
}
