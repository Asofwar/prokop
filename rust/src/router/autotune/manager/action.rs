use super::*;
pub(super) fn remove_stale_apply_dirs() {
    let dir = env_or("PROKOP_AUTOTUNE_TMPDIR", "/tmp");
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        if name
            .to_str()
            .and_then(|s| s.strip_prefix("prokop-autotune-apply."))
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric()))
            && entry.file_type().is_ok_and(|t| t.is_dir())
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}
fn crashed(s: &mut Value, p: &Value) -> Value {
    if s["worker"]["state"] != "running" {
        return Value::Null;
    }
    let mut old = s["worker"].clone();
    let now = at();
    update(&mut old, json!({"state":"crashed","detected_at":now}));
    let name = old.s("group");
    if old["phase"] == "applying" && state::valid(&name) {
        let manual = old["kind"] == "apply";
        let started = old["phase_at"].as_u64().filter(|n| *n > 0).unwrap_or(now);
        array(&mut s["applies"]).push(json!({"at":started,"group":name,"candidate":old["candidate"],"representative":null,
            "status":"unknown","reason":"worker_crashed_during_apply","counted":!manual,"attempted":true,
            "trigger":if manual{"manual"}else{"automatic"}}));
        let g = &mut s["groups"][&name];
        if !g.is_object() {
            *g = decision::empty();
        }
        decision::cooldown(g, &old.s("candidate"), p, now);
        decision::reset(g);
    }
    old
}
impl Manager<'_> {
    pub(super) fn begin(
        &self,
        trigger: &str,
        scope: &str,
        started: u64,
        p: &Value,
        extra: Value,
    ) -> Option<(Value, Value)> {
        let mut previous = Value::Null;
        let mut crash = Value::Null;
        let pid = process::foreground_pid(self.router, "autotune/manager").to_string();
        if !state::update(|s| {
            crash = crashed(s, p);
            previous = s["worker"].take();
            s["worker"] = json!({"state":"running","pid":pid,"ticks":process::ticks(&pid),"trigger":trigger,
                "scope":scope,"started_at":started,"phase":"measuring"});
            update(&mut s["worker"], extra);
        }) {
            return None;
        }
        if crash.is_object() {
            self.history("autotune_run", "failure", "", "");
        }
        Some((crash, previous))
    }
    fn check_watch(
        &self,
        name: &str,
        rows: &[Value],
        targets: &[Value],
        g: &Value,
        full: &mut Value,
    ) -> std::result::Result<(), &'static str> {
        let mut watched = groups::watched(g, targets);
        watched.retain(|t| t.on("enabled"));
        if watched.is_empty() && g["watch"].is_null() {
            return Ok(());
        }
        if watched.is_empty() {
            return Err("watch_changed");
        }
        let catalog = catalog::Catalog::load(self.router).map_err(|_| "watch_changed")?;
        let (expanded, _) = lists::expand(rows, targets);
        let current = groups::compute(&catalog, rows, &expanded, &state::load(), false);
        let group = &current["groups"][name];
        if !group.is_object() || group["fingerprint"] != g["fingerprint"] {
            return Err("watch_changed");
        }
        let mut confirmed = false;
        for t in &watched {
            let sample = watch::sample(t, group.on("source_scoped"));
            if sample["status"] == "unknown" {
                return Err("application_unverified");
            }
            if sample["status"] == "failure" && g["watch"][t.s("id")].number("failures", 0) >= 3 {
                confirmed = true;
            }
        }
        if !confirmed {
            return Err("degradation_not_confirmed");
        }
        full["watch_ids"] = json!(watched.iter().map(|t| t.s("id")).collect::<Vec<_>>());
        Ok(())
    }
    pub(super) fn apply_group(
        &self,
        name: &str,
        r: &Value,
        mut full: Value,
        dns: &str,
        trigger: &str,
        g: &Value,
    ) -> Value {
        let manual = trigger == "manual";
        let mut record = json!({"at":at(),"group":name,"candidate":r["candidate"],"representative":r["representative"],
              "status":"not_applied","reason":null,"counted":false,"trigger":if manual{"manual"}else{"automatic"}});
        let mut refuse = |why: &str| {
            record["reason"] = why.into();
            record.clone()
        };
        if let Some(why) = self.blocker(true) {
            return refuse(&why);
        }
        let Some(rows) = sections() else {
            return refuse("mode_changed");
        };
        let data = policy::load(&rows);
        if data["policy"]["mode"] != if manual { "recommend" } else { "auto" } {
            return refuse("mode_changed");
        }
        if let Err(why) = self.check_watch(name, &rows, data.items("targets"), g, &mut full) {
            return refuse(why);
        }
        let Ok(dir) = TempDir::new(&tmp_prefix("apply")) else {
            return refuse("tempdir_unavailable");
        };
        let selection = dir.0.join("selection.json");
        let file = dir.0.join("plan.json");
        if private_json(&selection, &full).is_err() {
            return refuse("plan_unavailable");
        }
        let plan = self.apply(&["plan", &selection.to_string_lossy(), dns]);
        if plan.is_null() {
            return refuse("plan_unavailable");
        }
        if plan["status"] == "no_change_required" {
            update(
                &mut record,
                json!({"status":"no_change_required","reason":plan["reason"],"outcome":decision::outcome(&plan)}),
            );
            return record;
        }
        if plan["status"] != "ready" {
            return refuse(&format!("plan_{}:{}", plan.s("status"), plan.s("reason")));
        }
        if plan["owner"]["section"] != name {
            return refuse("owner_changed");
        }
        if plan["selected"] != r["candidate"] {
            return refuse("plan_candidate_differs");
        }
        if private_json(&file, &plan).is_err() {
            return refuse("plan_write_failed");
        }
        if self.cancelled() {
            return refuse("interrupted");
        }
        if !state::update(|s| {
            if s["worker"].is_object() {
                update(
                    &mut s["worker"],
                    json!({"phase":"applying","group":name,"candidate":r["candidate"],"phase_at":at()}),
                );
            }
        }) {
            return refuse("state_write_failed");
        }
        let path = file.to_string_lossy();
        let mut args = vec!["apply", path.as_ref(), dns];
        if trigger == "schedule" {
            args.push("observed");
        }
        let response = self.apply(&args);
        let outcome = decision::outcome(&response);
        record["status"] = outcome["status"].clone();
        record["reason"] = if response.is_object() {
            response["reason"].clone()
        } else {
            "apply_output_invalid".into()
        };
        record["counted"] = (!manual && outcome.on("counted")).into();
        record["attempted"] = outcome["counted"].clone();
        if response["started_at"].is_i64() {
            record["apply_started_at"] = response["started_at"].clone();
        }
        if let Some(history) = outcome["history"].as_str() {
            self.history(
                "autotune_apply",
                history,
                &record.s("trigger"),
                &r.s("candidate"),
            );
        }
        record["outcome"] = outcome;
        record
    }
}
