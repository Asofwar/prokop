use super::*;
const KEEP: usize = 10;
const MODULE: &str = "autotune/manager";
fn valid(id: &str) -> bool {
    id.split_once('_').is_some_and(|(a, b)| {
        a.len() <= 12 && b.len() <= 10 && decimal(a).is_some() && decimal(b).is_some()
    })
}
fn dir() -> PathBuf {
    env::var_os("PROKOP_AUTOTUNE_JOBS_DIR")
        .filter(|s| !s.is_empty())
        .map_or_else(|| guard::dir().join("jobs"), PathBuf::from)
}
fn path(id: &str) -> PathBuf {
    dir().join(format!("{id}.json"))
}
fn mode(apply: bool) -> &'static str {
    if apply {
        "apply-job"
    } else {
        "run-job"
    }
}
fn kind(apply: bool) -> &'static str {
    if apply {
        "apply"
    } else {
        "run"
    }
}
fn job(id: &str) -> Option<Value> {
    if !valid(id) {
        return None;
    }
    let v = read_json(path(id));
    (v.is_object() && v["id"] == id).then_some(v)
}
fn progress(id: &str) -> Value {
    let mut state = state::load();
    let w = state["worker"].take();
    if w["kind"] != "apply" || w["job"] != id || w["state"] != "running" {
        return json!({"phase":"starting","apply_phase":null});
    }
    let mut v = json!({"phase":"checking","apply_phase":null});
    if w["phase"] == "applying" {
        v["phase"] = "applying".into();
        let s = read_json(apply_file());
        if s.number("started_at", 0) >= w.number("phase_at", 0).saturating_sub(1) && applying(&s) {
            v["apply_phase"] = s["phase"].clone();
        }
    }
    v
}
impl Manager<'_> {
    fn alive(&self, j: &Value) -> bool {
        let identity = process::Identity {
            pid: j.s("pid"),
            ticks: j.s("ticks"),
        };
        let op = mode(j["kind"] == "apply");
        let source = self.router.modules().join(format!("{MODULE}.uc"));
        if identity.ticks.is_empty()
            || !identity.module(
                self.router,
                MODULE,
                &source.to_string_lossy(),
                op,
                false,
                false,
            )
        {
            return false;
        }
        process::argv(&identity.pid)
            .windows(2)
            .any(|a| a[0] == op && a[1] == j["id"])
    }
    fn prune(&self, save: &str) {
        let mut ids = vec![];
        for entry in fs::read_dir(dir()).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|n| n.strip_suffix(".json"))
                .filter(|id| valid(id))
            else {
                continue;
            };
            let time = id
                .split_once('_')
                .and_then(|(s, _)| decimal(s))
                .unwrap_or_default();
            ids.push((time, id.to_owned()));
        }
        ids.sort_unstable();
        let mut n = ids.len().saturating_sub(KEEP);
        for (_, id) in ids {
            if n == 0 {
                break;
            }
            if id == save || job(&id).is_some_and(|j| j["state"] == "running" && self.alive(&j)) {
                continue;
            }
            if fs::remove_file(path(&id)).is_ok() {
                n -= 1;
            }
        }
    }
    pub(super) fn start_job(&self, apply: bool, scope: &str) -> Value {
        if !state::valid(scope) {
            return error(if apply {
                "invalid_group"
            } else {
                "invalid_scope"
            });
        }
        if !ready() {
            return error("state_dir_unavailable");
        }
        if worker_lock().is_none() {
            return result("busy", "autotune_worker_running");
        }
        let now = at();
        let id = format!("{now}_{}", my_pid());
        let job = json!({"id":id,"kind":kind(apply),"scope":scope,"state":"starting","created_at":now,
            "started_at":null,"finished_at":null,"pid":null,"ticks":null,"result":null});
        if cache::private_dir(&dir()).is_err() || private_json(path(&id), &job).is_err() {
            return error("job_write_failed");
        }
        if self
            .router
            .module(MODULE, &[mode(apply), &id, scope])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_err()
        {
            let _ = fs::remove_file(path(&id));
            return error("job_start_failed");
        }
        self.prune(&id);
        json!({"status":"ok","job":id})
    }
    pub(super) fn job(&self, id: &str, scope: &str, apply: bool) -> Value {
        let Some(mut j) = job(id) else {
            return error("unknown_job");
        };
        if j["state"] != "starting" || j["scope"] != scope || j.opt("kind", "run") != kind(apply) {
            return error("unknown_job");
        }
        let pid = process::foreground_pid(self.router, MODULE).to_string();
        let Some(ticks) = process::ticks(&pid) else {
            return error("job_start_failed");
        };
        update(
            &mut j,
            json!({"pid":pid,"ticks":ticks,"state":"running","started_at":at()}),
        );
        if private_json(path(id), &j).is_err() {
            return error("job_write_failed");
        }
        let output = if apply {
            self.manual(scope, id)
        } else {
            self.run(scope, "manual")
        };
        update(
            &mut j,
            json!({"state":"finished","finished_at":at(),"result":output}),
        );
        recorded(output, private_json(path(id), &j).is_ok())
    }
    pub(super) fn job_status(&self, id: &str) -> Value {
        if !valid(id) {
            return error("invalid_job");
        }
        let Some(mut j) = job(id) else {
            return error("unknown_job");
        };
        if j["state"] == "running" && !self.alive(&j)
            || j["state"] == "starting"
                && at() as i64 > j.number("created_at", 0).saturating_add(30)
        {
            j["state"] = "lost".into();
        }
        if j["kind"] == "apply" && j["state"] == "running" {
            j["progress"] = progress(id);
        }
        json!({"status":"ok","job":j})
    }
}
