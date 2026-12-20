use super::*;

fn not_begun(
    scope: &str,
    trigger: &str,
    started: u64,
    status: &str,
    why: &str,
    stored: Value,
) -> Value {
    let worker = json!({"state":"finished","trigger":trigger,"scope":scope,"started_at":started,"finished_at":at(),
        "result":status,"reason":why,"groups":[],"tuned":[],"unmeasured":[],"applied":null,"recovered":null});
    let retry = (trigger == "schedule").then(|| at() + RETRY);
    let next = retry.map_or_else(|| state::delayed(stored)["next_run_at"].take(), Value::from);
    let _ = private_json(
        guard::dir().join("postponed.json"),
        &json!({"worker":worker,"next_run_at":next}),
    );
    json!({"status":if status=="skipped"{"ok"}else{"failed"},"result":status,"reason":why,"trigger":trigger,
        "scope":scope,"groups":{},"tuned":[],"unmeasured":[],"outside":[],"applied":null,"recovered":null,"next_run_at":retry})
}
fn tune(
    t: &Value,
    probes: &str,
    dns: &str,
    provider: &str,
    catalog: &catalog::Catalog,
    m: &Manager,
) -> Value {
    let once = |tier: u8| {
        let progress = guard::dir().join("tune-progress.json");
        let _ = fs::remove_file(&progress);
        let mut opts = vec![
            "diag=1".to_owned(),
            format!("provider={provider}"),
            format!("tier={tier}"),
        ];
        let large = &t["large"];
        if large.is_object() {
            for k in ["path", "min_bytes"] {
                opts.push(format!("{k}={}", large.s(k)));
            }
        }
        if !t["watch_min_bps"].is_null() {
            if t.number("watch_min_bps", 0) == 0 || !large.is_object() {
                return result("inconclusive", "missing_object");
            }
            opts.push(format!("watch_min_bps={}", t.s("watch_min_bps")));
        }
        let mut cmd = m.router.module(
            "autotune/isolation",
            &[
                "tune",
                &t.s("host"),
                &format!("max:{probes}"),
                dns,
                "",
                "",
                &opts.join(","),
            ],
        );
        let r = tool(cmd.env("PROKOP_AUTOTUNE_PROGRESS", progress));
        if r.is_object() {
            r
        } else {
            error("tune_output_invalid")
        }
    };
    let mut first = once(1);
    if first["status"] != "inconclusive"
        || !matches!(
            first["reason"].as_str(),
            Some("all_failed" | "no_stable_candidate")
        )
        || !catalog
            .entries
            .iter()
            .any(|e| e["provider"] == provider && e["tier"] == 2)
        || m.cancelled()
    {
        return first;
    }
    let mut second = once(2);
    if second["status"] == "selected" {
        second["tiers"] = json!([1, 2]);
        second["tier1"] = json!({"status":first["status"],"reason":first["reason"]});
        return second;
    }
    if matches!(second["status"].as_str(), Some("busy" | "interrupted")) {
        return second;
    }
    first["tiers"] = json!([1, 2]);
    first["tier2"] = json!({"status":second["status"],"reason":second["reason"]});
    first
}
fn choose(groups: &Value, scope: &str, rotation: u64) -> Option<Vec<String>> {
    let mut ids = names(groups);
    ids.sort_unstable();
    match scope {
        "all" => Some(ids),
        "auto" if ids.is_empty() => Some(ids),
        "auto" => Some(vec![ids.swap_remove((rotation % ids.len() as u64) as usize)]),
        _ if ids.iter().any(|n| n == scope) => Some(vec![scope.into()]),
        _ => None,
    }
}
struct Progress {
    started: u64,
    items: Vec<Value>,
}
impl Progress {
    fn new(started: u64, chosen: &[String], groups: &Value, measured: &[Value], s: &Value) -> Self {
        let mut items = vec![];
        for name in chosen {
            for id in groups[name].items("targets") {
                if let Some(t) = measured.iter().find(|t| t["id"] == *id) {
                    let duration = groups::last(s, t).number("duration_s", 0);
                    items.push(json!({"id":id,"host":t["host"],"parent":t["parent"],"group":name,"state":"pending",
                        "expected_s":if duration>0{duration}else{150}}));
                }
            }
        }
        let progress = Self { started, items };
        if !progress.items.is_empty() {
            progress.publish();
        }
        progress
    }
    fn publish(&self) {
        let done = self
            .items
            .iter()
            .filter(|v| matches!(v["state"].as_str(), Some("done" | "skipped")))
            .count();
        let _ = private_json(
            guard::dir().join("run-progress.json"),
            &json!({"started_at":self.started,"total":self.items.len(),"done":done,"items":self.items}),
        );
    }
    fn set(&mut self, id: &str, change: Value) {
        if let Some(item) = self.items.iter_mut().find(|i| i["id"] == id) {
            update(item, change);
        }
        self.publish();
    }
}
struct Run<'a> {
    rows: &'a [Value],
    config: &'a Value,
    local: Value,
    trigger: &'a str,
    started: u64,
    chosen: Vec<String>,
    outside: Value,
    report: Value,
    tuned: Vec<String>,
    unmeasured: Vec<Value>,
    summaries: Value,
    groups: Value,
    applied: Value,
    observation: Value,
}
impl Run<'_> {
    fn merge(&mut self, worker: Value, rotation: Option<u64>, next: Option<u64>) -> bool {
        // Resolve list members before acquiring the state lock. A slow DNS
        // server must not stall edits of unrelated targets.
        let rows = sections();
        let current = rows
            .as_ref()
            .map(|r| lists::expand(r, policy::load(r).items("targets")).0);
        state::update(|s| {
            if let (Some(rows), Some(targets)) = (rows, current) {
                for t in &targets {
                    let id = t.s("id");
                    if self.summaries[&id].is_object() && t["host"] == self.summaries[&id]["host"] {
                        s["targets"][&id] = self.summaries[&id].take();
                    }
                }
                update(&mut s["groups"], self.groups.take());
                if let Some(m) = s["targets"].as_object_mut() {
                    m.retain(|id, _| targets.iter().any(|t| t["id"] == *id));
                }
                if let Some(m) = s["groups"].as_object_mut() {
                    m.retain(|name, _| section(&rows, name).is_some());
                }
            }
            if self.applied.is_object() {
                array(&mut s["applies"]).push(self.applied.clone());
            }
            s["worker"] = worker;
            if let Some(n) = rotation {
                s["rotation"] = n.into();
            }
            if let Some(n) = next {
                s["next_run_at"] = n.into();
            }
            if self.observation.is_object() {
                s["observation"] = self.observation.take();
            }
        })
    }
    fn watch_group(
        &mut self,
        name: &str,
        g: &Value,
        watched: &[Value],
        progress: &mut Progress,
    ) -> Option<Value> {
        let prior = &self.local["groups"][name];
        let previous = if g["fingerprint"] == prior["fingerprint"] {
            &prior["watch"]
        } else {
            &Value::Null
        };
        if self.trigger != "schedule" {
            return Some(previous.clone());
        }
        let missing = self
            .config
            .items("targets")
            .iter()
            .filter(|t| {
                t.on("enabled")
                    && !t["watch_min_bps"].is_null()
                    && prior["watch"][t.s("id")].is_object()
                    && self
                        .outside
                        .as_array()
                        .is_some_and(|v| v.iter().any(|o| o["id"] == t["id"]))
            })
            .collect::<Vec<_>>();
        if watched.is_empty() && missing.is_empty() {
            return Some(previous.clone());
        }
        let now = at();
        let mut cur = watch::measure(watched, previous, g.on("source_scoped"), now);
        let mut samples = cur["samples"].take();
        for t in missing {
            samples[t.s("id")] = json!({"status":"unknown","reason":"path_unproven","at":at(),"key":watch::identity(t),"failures":0});
            cur["unknown"] = true.into();
        }
        if cur.on("degraded") && !cur.on("unknown") {
            return Some(samples);
        }
        let why = if cur.on("unknown") {
            "application_unverified"
        } else {
            "watching"
        };
        let res = result("inconclusive", why);
        let mut group = if prior.is_object() {
            prior.clone()
        } else {
            decision::empty()
        };
        decision::reset(&mut group);
        update(
            &mut group,
            json!({"fingerprint":g["fingerprint"],"current":g["current"],"targets":g["targets"],"label":g["label"],
            "source_scoped":g["source_scoped"],"watch":samples,"events":[],"result":res,
            "last":{"status":"inconclusive","reason":why,"at":at(),"trigger":self.trigger},"decision":{"at":at(),"reason":why}}),
        );
        self.groups[name] = group;
        self.report[name] = json!({"result":res,"watch":samples,"decision":why,"ready":false});
        for id in g.list("targets") {
            progress.set(&id, json!({"state":"skipped","reason":why}));
        }
        None
    }

    fn measure(
        &mut self,
        m: &Manager,
        catalog: &catalog::Catalog,
        measured: &[Value],
        computed: &Value,
    ) -> Option<String> {
        let all = &computed["groups"];
        let mut progress = Progress::new(self.started, &self.chosen, all, measured, &self.local);
        let p = &self.config["policy"];
        for name in &self.chosen.clone() {
            let g = &all[name];
            let watched = groups::watched(g, measured);
            let Some(samples) = self.watch_group(name, g, &watched, &mut progress) else {
                continue;
            };
            // Discard full probe details after this group. Summaries are
            // sufficient for aggregation and are the only data saved to flash.
            let mut results = std::collections::HashMap::new();
            let mut hosts = std::collections::HashSet::new();
            let ids = g.list("targets");
            for id in &ids {
                if m.cancelled() {
                    return Some("interrupted".into());
                }
                if let Some(why) = m.blocker(false) {
                    return Some(why);
                }
                let Some(t) = measured.iter().find(|t| t["id"] == *id) else {
                    continue;
                };
                hosts.insert(t.s("host"));
                let Some(dns) = resolver(t, self.rows) else {
                    self.unmeasured
                        .push(json!({"id":id,"reason":"resolver_missing"}));
                    progress.set(id, json!({"state":"skipped","reason":"resolver_missing"}));
                    continue;
                };
                let begun = at();
                progress.set(id, json!({"state":"running","started_at":begun}));
                let r = tune(
                    t,
                    &p.s("probes"),
                    &dns,
                    &g.opt("provider", "zapret"),
                    catalog,
                    m,
                );
                if r["status"] == "busy" {
                    return Some("autotune_in_progress".into());
                }
                if r["status"] == "interrupted" {
                    return Some("interrupted".into());
                }
                self.summaries[id] = state::summarize(t, g, name, &r, begun);
                progress.set(id,json!({"state":"done","finished_at":at(),"status":r["status"],"selected":r["selected"],
                    "confidence":r["confidence"],"reason":r["reason"]}));
                results.insert(id.as_str(), (r, dns));
                self.tuned.push(id.clone());
                // Retain a completed measurement even if a stop arrived during its probe.
                if m.cancelled() {
                    return Some("interrupted".into());
                }
            }
            let mut agg = groups::aggregate(catalog, self.rows, name, g, &self.summaries);
            if !watched.is_empty()
                && agg["status"] == "recommendation"
                && (hosts.len() < 2
                    || ids
                        .iter()
                        .any(|id| self.summaries[id]["status"] != "selected"))
            {
                agg = result("inconclusive", "multiple_targets_required");
            }
            let prior = &self.local["groups"][name];
            let mut group = decision::observe(prior, &agg, g, p, at(), self.trigger);
            if group["ready"] == true && prior["ready"] != true {
                m.history("autotune_recommendation", "success", "", "");
            }
            if watched.is_empty() {
                remove(&mut group, "watch");
            } else {
                group["watch"] = samples;
            }
            let mut reason = if self.applied.is_object() {
                Some("one_apply_per_run".into())
            } else {
                decision::decide(p, self.trigger, g, &group, &self.local, at())
            };
            let representative = agg.s("representative");
            let rep = results.remove(representative.as_str());
            if reason.is_none() && rep.is_none() {
                reason = Some("representative_not_measured".into());
            }
            group["decision"] = json!({"reason":reason,"at":at()});
            let mut report = json!({"result":agg,"events":group["events"],"ready":group["ready"],"required":group["required"],"decision":reason,"apply":null});
            if let (None, Some((full, dns))) = (reason, rep) {
                let mut record = m.apply_group(name, &agg, full, &dns, self.trigger, &group);
                if record["status"] == "applied" && self.trigger == "schedule" {
                    self.observation = observation::start(name, &record, p, at());
                    if self.observation.is_null() {
                        record["observation"] =
                            json!({"status":"unavailable","reason":"apply_id_missing"});
                    }
                }
                decision::applied(&mut group, &record, p);
                report["apply"] = record.clone();
                self.applied = record;
            }
            self.groups[name] = group;
            self.report[name] = report;
        }
        None
    }
}
impl Manager<'_> {
    pub(super) fn run(&self, scope: &str, trigger: &str) -> Value {
        if !state::valid(scope) {
            return error("invalid_scope");
        }
        if !ready() {
            return error("state_dir_unavailable");
        }
        let Some(_lock) = worker_lock() else {
            return result("busy", "autotune_worker_running");
        };
        let started = at();
        let Some(rows) = sections() else {
            return error("config_unavailable");
        };
        let config = policy::load(&rows);
        let p = &config["policy"];
        let mut reason = self.blocker(false);
        let stored = state::load();
        if let Some(why) = &reason {
            if stored["worker"]["state"] != "running" {
                return not_begun(scope, trigger, started, "skipped", why, stored);
            }
        }
        let Some((crash, _)) = self.begin(trigger, scope, started, p, Value::Null) else {
            return not_begun(
                scope,
                trigger,
                started,
                "failed",
                "state_write_failed",
                stored,
            );
        };
        action::remove_stale_apply_dirs();
        let mut local = state::load();
        if local["recovered_at"].is_null() && !local["recovered_from"].is_null() {
            local["recovered_at"] = started.into();
        }
        let rotation = local.number("rotation", 0) as u64;
        let mut run = Run {
            rows: &rows,
            config: &config,
            local,
            trigger,
            started,
            chosen: vec![],
            outside: json!([]),
            report: json!({}),
            tuned: vec![],
            unmeasured: vec![],
            summaries: json!({}),
            groups: json!({}),
            applied: Value::Null,
            observation: Value::Null,
        };
        let mut unknown = false;
        if reason.is_none() {
            match catalog::Catalog::load(self.router) {
                Err(_) => reason = Some("catalog_unavailable".into()),
                Ok(catalog) => {
                    let (measured, _) = lists::expand(&rows, config.items("targets"));
                    let mut computed =
                        groups::compute(&catalog, &rows, &measured, &run.local, false);
                    run.outside = computed["outside"].take();
                    if let Some(names) = choose(&computed["groups"], scope, rotation) {
                        run.chosen = names;
                        reason = run.measure(self, &catalog, &measured, &computed);
                    } else {
                        unknown = true;
                        reason = Some("unknown_group".into());
                    }
                }
            }
        }
        let status = match reason.as_deref() {
            _ if unknown => "failed",
            None => "completed",
            Some("interrupted") => "interrupted",
            Some(_) => "skipped",
        };
        if status == "completed" && run.chosen.is_empty() {
            reason = Some("no_groups".into());
        }
        let next_rotation = (scope == "auto" && status == "completed" && !run.chosen.is_empty())
            .then(|| rotation.saturating_add(1));
        let next = (trigger == "schedule").then(|| {
            if status == "completed" {
                started + p.number("interval_seconds", 0) as u64
            } else {
                at() + RETRY
            }
        });
        let recovered=crash.is_object().then(||json!({"started_at":crash["started_at"],"trigger":crash["trigger"],"phase":crash["phase"],"group":crash["group"]}));
        let worker = json!({"state":"finished","trigger":trigger,"scope":scope,"started_at":started,"finished_at":at(),"result":status,
            "reason":reason,"groups":run.chosen,"tuned":run.tuned,"unmeasured":run.unmeasured,"applied":run.applied["status"],"recovered":recovered});
        let saved = run.merge(worker, next_rotation, next);
        for file in ["postponed.json", "run-progress.json", "tune-progress.json"] {
            let _ = fs::remove_file(guard::dir().join(file));
        }
        if unknown {
            return json!({"status":"failed","reason":"unknown_group","group":scope});
        }
        recorded(
            json!({"status":"ok","result":status,"reason":reason,"trigger":trigger,"scope":scope,"groups":run.report,
            "tuned":run.tuned,"unmeasured":run.unmeasured,"outside":run.outside,"applied":run.applied,"recovered":recovered,"next_run_at":next}),
            saved,
        )
    }
    pub(super) fn due(&self) -> Value {
        let Some(rows) = sections() else {
            return error("config_unavailable");
        };
        let config = policy::load(&rows);
        let p = &config["policy"];
        let mut observation = if p["mode"] != "auto" {
            self.tick()
        } else {
            Value::Null
        };
        if p["mode"] == "off" {
            return json!({"status":"ok","result":"skipped","reason":"mode_off","observation":observation});
        }
        if stop_requested() || !exists(runtime_file("PROKOP_EXPLICIT_START_FILE", "start.explicit"))
        {
            return json!({"status":"ok","result":"skipped","reason":"prokop_stopped","observation":observation});
        }
        if p["mode"] == "auto" {
            observation = self.tick();
        }
        let s = state::delayed(state::load());
        let now = at();
        let next = s["next_run_at"].as_u64().unwrap_or_default();
        let mut output =
            if now < next && next <= now + p.number("interval_seconds", 0) as u64 + RETRY {
                json!({"status":"ok","result":"skipped","reason":"not_due","next_run_at":next})
            } else if !config.items("targets").iter().any(|t| t.on("enabled")) {
                json!({"status":"ok","result":"skipped","reason":"no_targets"})
            } else {
                self.run("auto", "schedule")
            };
        if !observation.is_null() {
            output["observation"] = observation;
        }
        output
    }
}
