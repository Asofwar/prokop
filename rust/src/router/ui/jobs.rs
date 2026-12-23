use super::*;
use std::os::unix::fs::MetadataExt;

const EXITED: [&str; 4] = [
    "Service action worker exited unexpectedly",
    "Latency test worker exited unexpectedly",
    "Component action worker exited unexpectedly",
    "Subscription update worker exited unexpectedly",
];
pub(in crate::router) fn valid_id(id: &str) -> bool {
    !matches!(id, "" | "." | "..")
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}
pub(in crate::router) fn job_id() -> String {
    let t = now();
    format!("{}-{}", t.as_secs(), t.subsec_nanos())
}
pub(super) fn service_job(action: &str, source: &str, start: i64) -> Value {
    json!({"success":true,"running":true,"kind":"service","action":action,"source":source,
        "message":"Service action is running","pid":null,"started_at":start,"updated_at":null,"exit_code":null})
}
fn progress(done: i64, total: i64, failed: i64) -> Value {
    let completed = if total > 0 {
        done.clamp(0, total)
    } else {
        done.max(0)
    };
    json!({"completed":completed,"total":total.max(0),"failed":failed.max(0)})
}
pub(super) fn latency_job(
    kind: &str,
    section: &str,
    tag: &str,
    start: i64,
    with_progress: bool,
) -> Value {
    let mut state = json!({"success":true,"running":true,"kind":"latency","latency_type":kind,"section":section,"tag":tag,
        "message":"Latency test is running","pid":null,"started_at":start,"updated_at":null,"exit_code":null});
    if with_progress && kind == "proxy_list" {
        let tags: Value = serde_json::from_str(tag).unwrap_or_default();
        let total = values(&tags)
            .iter()
            .filter(|v| v.as_str().is_some_and(|s| !s.is_empty()))
            .count();
        state["progress"] = progress(0, total as i64, 0)
    }
    state
}
pub(super) fn object(path: impl AsRef<Path>) -> Value {
    let data = read_json(path);
    if data.is_object() {
        data
    } else {
        json!({})
    }
}
pub(super) fn set_pid(path: &Path, pid: &str) -> bool {
    let mut v = object(path);
    if decimal(pid).is_none() || v["running"] != true {
        return false;
    }
    v["pid"] = pid.into();
    v["pid_ticks"] = process::ticks(pid).unwrap_or_default().into();
    private_json(path, &v).is_ok()
}
pub(super) fn finished(
    path: &Path,
    success: bool,
    message: &str,
    code: &str,
    time: i64,
    reason: &str,
) -> Value {
    let mut v = object(path);
    v["success"] = success.into();
    v["running"] = false.into();
    v["message"] = message.into();
    v["exit_code"] = if code.is_empty() {
        Value::Null
    } else {
        number(code).into()
    };
    v["updated_at"] = time.into();
    if success {
        remove(&mut v, "reason")
    } else {
        v["reason"] = default_reason(reason).into()
    }
    v
}
pub(super) fn finish(path: &Path, success: bool, message: &str, code: &str, reason: &str) -> bool {
    private_json(
        path,
        &finished(path, success, message, code, seconds(), reason),
    )
    .is_ok()
}
pub(in crate::router) fn stale(mut v: Value, message: &str, time: i64) -> Value {
    if v["running"] == true {
        v["success"] = false.into();
        v["running"] = false.into();
        v["message"] = message.into();
        v["reason"] = "stale".into();
        v["exit_code"] = Value::Null;
        v["updated_at"] = time.into();
    }
    v
}
pub(super) fn ack(mut v: Value, time: i64) -> Value {
    if v["running"] == false {
        v["acked_at"] = time.into()
    }
    v
}
pub(super) fn expired(job: &Value, now: Option<u64>, ttl: Option<u64>) -> bool {
    match (decimal(&job.s("acked_at")), now, ttl) {
        (Some(ack), Some(now), Some(ttl)) => {
            now > 0 && now.checked_sub(ack).is_some_and(|age| age >= ttl)
        }
        _ => false,
    }
}
pub(in crate::router) fn grace(job: &Value, time: i64, ttl: i64) -> bool {
    let started = number(&job.s("started_at"));
    started > 0 && time > 0 && time - started < ttl
}
pub(in crate::router) fn refresh_plan(job: &Value, time: i64, ttl: i64) -> String {
    if job["running"] != true {
        return "skip".into();
    }
    let recent = grace(job, time, ttl);
    let pid = job.s("pid");
    if decimal(&pid).is_some() {
        format!("pid\t{pid}\t{}", bit(!recent))
    } else if recent {
        "skip".into()
    } else {
        "stale".into()
    }
}
pub(in crate::router) fn alive(job: &Value) -> bool {
    let pid = job.s("pid");
    if !process::valid_pid(&pid) {
        return false;
    }
    if job["pid_ticks"].is_null() {
        return process::signal_pid(&pid, "-0");
    }
    let start = job.s("pid_ticks");
    !start.is_empty() && process::ticks(&pid) == Some(start)
}
fn refreshed(path: &Path, job: Value, kind: usize, now: i64) -> Value {
    if job["running"] != true
        || grace(
            &job,
            now,
            number(&env_or("PROKOP_UI_ACTION_STALE_GRACE_SECONDS", "15")),
        )
        || alive(&job)
    {
        return job;
    }
    // Re-read only suspected stale jobs. A concurrent completion or PID
    // handoff must not be overwritten with a stale status.
    let latest = read_json(path);
    if latest != job {
        return latest;
    }
    let updated = stale(job, EXITED[kind], now);
    let _ = private_json(path, &updated);
    updated
}
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension().is_some_and(|ext| ext == "json")
                && p.file_name()
                    .is_some_and(|name| !name.as_encoded_bytes().starts_with(b"."))
        })
        .collect();
    files.sort_unstable();
    files
}
fn remove_state(path: &Path) {
    remove_file(path);
    remove_file(path.with_extension("out"));
    remove_file(path.with_extension("out.json"));
}
pub(super) fn scan_dir(dir: &Path, kind: Option<usize>) -> Value {
    let now = seconds();
    let ttl = decimal(&env_or("PROKOP_UI_ACTION_ACKED_TTL_SECONDS", "15"));
    let minutes = decimal(&env_or("PROKOP_UI_ACTION_FINISHED_TTL_MINUTES", "60"));
    let mut jobs = Vec::new();
    for path in files(dir) {
        let mut job = read_json(&path);
        if !job["running"].is_boolean()
            || job["running"] == false
                && (expired(&job, Some(now as u64), ttl)
                    || minutes.is_some_and(|min| {
                        fs::metadata(&path).is_ok_and(|m| {
                            now.saturating_sub(m.mtime()).max(0) as u64 > min.saturating_mul(60)
                        })
                    }))
        {
            remove_state(&path);
            continue;
        }
        let Some(kind) = kind else { continue };
        job = refreshed(&path, job, kind, now);
        if !job["running"].is_boolean() {
            continue;
        }
        let id = path.file_stem().unwrap_or_default().to_string_lossy();
        if kind == COMPONENT && job["running"] == true && valid_id(&id) {
            if let Some(progress) =
                status::component_progress(&read_json(path.with_extension("progress")))
            {
                job["progress"] = progress
            }
        }
        job["job_id"] = id.as_ref().into();
        jobs.push(job);
    }
    Value::Array(jobs)
}
pub(super) fn active_at(dir: &Path) -> String {
    files(dir)
        .into_iter()
        .map(read_json)
        .find_map(|v| (v["running"] == true && !v.s("action").is_empty()).then(|| v.s("action")))
        .unwrap_or_default()
}
pub(super) fn active(actions: &Value) -> String {
    values(actions)
        .iter()
        .find_map(|v| (v["running"] == true && !v.s("action").is_empty()).then(|| v.s("action")))
        .unwrap_or_default()
}
impl Ui<'_> {
    pub(super) fn scan(&self) -> Value {
        self.ensure();
        let mut actions = json!({});
        for (kind, name) in KINDS.iter().enumerate() {
            actions[*name] = scan_dir(&self.dirs[kind], Some(kind))
        }
        actions
    }
    pub(super) fn component_running(&self, component: &str) -> bool {
        files(&self.dirs[COMPONENT])
            .into_iter()
            .map(read_json)
            .any(|v| v["running"] == true && v.s("component") == component)
    }
    pub(super) fn progress(&self, path: &str, done: &str, total: &str, failed: &str) -> bool {
        let path = Path::new(path);
        if path.parent() != Some(self.dirs[LATENCY].as_path())
            || !path.extension().is_some_and(|s| s == "json")
            || path.is_symlink()
        {
            return false;
        }
        let mut job = read_json(path);
        if job["kind"] != "latency" || job["running"] != true {
            return false;
        }
        job["progress"] = progress(number(done), number(total), number(failed));
        job["updated_at"] = seconds().into();
        private_json(path, &job).is_ok()
    }
    pub(super) fn defer(&self, id: &str) -> bool {
        let Some(path) = self.path(SERVICE, id) else {
            return false;
        };
        let mut job = read_json(&path);
        if job["kind"] != "service" || job["running"] != true {
            return false;
        }
        job["deferred"] = true.into();
        job["message"] = format!(
            "Service {} is deferred until another operation releases the runtime lock",
            job.s("action")
        )
        .into();
        private_json(path, &job).is_ok()
    }
    pub(super) fn status(&self, kind: usize, id: &str) -> u8 {
        let Some(path) = self.path(kind, id) else {
            return error(
                if kind == SERVICE {
                    "Invalid service action job id"
                } else {
                    "Invalid latency test job id"
                },
                "invalid_input",
            );
        };
        if !path.exists() {
            return error(
                if kind == SERVICE {
                    "Service action job was not found"
                } else {
                    "Latency test job was not found"
                },
                "not_found",
            );
        }
        refreshed(&path, read_json(&path), kind, seconds());
        print!("{}", read(path));
        0
    }
    pub(super) fn ack(&self, kind: &str, id: &str) -> u8 {
        let Some(index) = KINDS.iter().position(|s| *s == kind) else {
            return error("Invalid UI action kind", "invalid_input");
        };
        let Some(path) = self.path(index, id) else {
            return error("Invalid UI action job id", "invalid_input");
        };
        if !path.exists() {
            return response(true, id, "UI action already acknowledged", "");
        }
        let job = object(&path);
        if job["running"] == true {
            return response(false, id, "UI action is still running", "busy");
        }
        if private_json(path, &ack(job, seconds())).is_err() {
            return response(false, id, "Failed to acknowledge UI action", "");
        }
        response(true, id, "UI action acknowledged", "")
    }
}
