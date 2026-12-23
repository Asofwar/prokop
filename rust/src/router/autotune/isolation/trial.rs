use super::*;
use counters::{counters, delta, packets, queued};
pub(super) struct Run {
    pub ip: String,
    pub host: String,
    before: Value,
}
fn summary(probes: &[Value]) -> Value {
    let mut tls: Vec<_> = probes
        .iter()
        .filter(|p| p["class"] == "success")
        .map(|p| &p["time_appconnect_ms"])
        .collect();
    tls.sort_unstable_by_key(|v| v.as_i64().unwrap_or(0));
    json!({"attempts":probes.len(),"successes":tls.len(),"success_rate":tls.len() as f64/probes.len().max(1) as f64,
            "median_tls_ms":tls.get(tls.len()/2)})
}
fn resolution_error(v: &mut Value, host: &str, resolved: &Value, tune: bool) {
    let reason = resolved.s("reason");
    if !tune {
        status(v, "completed", "dns_failure");
        v["probes"] = json!([{"host":host,"class":"dns_failure","detail":reason}]);
        v["summary"] = summary(v.items("probes"));
        return;
    }
    v["target"]["dns"] = reason.clone().into();
    let rejected = resolved.list("rejected");
    if reason == "non_public_answer" && rejected.iter().any(|ip| !routing::fakeip(ip)) {
        status(v, "inconclusive", "dns_spoofed");
        v["block"] = json!({"type":"dns_spoof","evidence":{"answers":rejected.len()}});
    } else {
        status(v, "inconclusive", "target_unresolved");
    }
}
impl Trial<'_> {
    fn ready(&self, v: &mut Value, tune: bool) -> Step {
        if !self.guards().is_empty() {
            return Err("guard_active");
        }
        if table_state(VERIFY) != "absent"
            && (!quiet("nft", &["delete", "table", "inet", VERIFY])
                || table_state(VERIFY) != "absent")
        {
            return Err("verify_path_present");
        }
        if exists(env_or(
            "PROKOP_SNAPSHOT_LOCK_DIR",
            "/var/run/prokop/config-snapshot.lock",
        )) {
            return Err("snapshot_operation_in_progress");
        }
        let found = self.orphans();
        if !found.is_empty() {
            v["blocking_nfqws"] = Value::Array(found);
            return Err("queue_in_use");
        }
        self.available(tune)
    }
    pub(super) fn preflight(
        &mut self,
        v: &mut Value,
        host: &str,
        resolver: &str,
        ip: &str,
        tune: bool,
    ) -> Option<Run> {
        let (ok, recovered) = self.teardown(None, None);
        if !ok {
            reject(v, "stale_probe_state");
            v["cleanup"] = json!({"actions":recovered,"verified":self.verify_clean()});
            return None;
        }
        if !recovered.is_empty() {
            v["recovered"] = json!(recovered);
        }
        self.timeline.clear();
        if let Err(why) = self.ready(v, tune) {
            if why == "interrupted" {
                status(v, why, why);
            } else {
                reject(v, why);
            }
            return None;
        }
        v["target"] = json!({"host":host,"port":443,"resolver":(!resolver.is_empty()).then_some(resolver),"addresses":null,"ip":null,"route":null});
        if ip.is_empty() {
            let resolved = probe::resolve(host, resolver);
            v["target"]["addresses"] = resolved["addresses"].clone();
            if resolved["status"] != "ok" {
                resolution_error(v, host, &resolved, tune);
                return None;
            }
        } else {
            if !probe::valid_host(host) || !probe::public(ip) {
                reject(v, "invalid_target");
                return None;
            }
            v["target"]["addresses"] = json!([ip]);
        }
        let ip = text(&v["target"]["addresses"][0]);
        let route = self.route(&ip);
        v["target"]["ip"] = ip.clone().into();
        v["target"]["route"] = route.clone();
        if !route.on("ok") {
            unavailable(v, &route.s("reason"));
            return None;
        }
        v["contract"] = self.contract(&ip, &route);
        if !v["contract"].on("ok") {
            unavailable(v, "bypass_contract");
            return None;
        }
        let (prod, before) = self.snapshot(&ip);
        let opts = json!({"probe_mark":self.mark,"own_table":TABLE,"own_priority":-151,"prod_table":self.prod,
            "reply_dev":route["dev"],"sets":v["contract"]["sets"]});
        let contract = contract::evaluate(&prod, &Value::Null, &opts, &self.catalog.constants);
        if !contract.on("ok") {
            v["contract"] = contract;
            unavailable(v, "bypass_contract_changed");
            return None;
        }
        if before.s("prokop_table_hash").is_empty() || before.s("ip_rules_hash").is_empty() {
            unavailable(v, "snapshot_unavailable");
            return None;
        }
        self.event("T0", "pre-state recorded", Value::Null);
        Some(Run {
            ip,
            host: host.into(),
            before,
        })
    }
    pub(super) fn enabled(&self) -> bool {
        self.router
            .settings()
            .is_ok_and(|s| yes(s.s("nfqws_first_packets").trim()))
    }
    pub(super) fn begin(
        &mut self,
        v: &mut Value,
        active: &Value,
        rules: &[Spec],
        debug: bool,
    ) -> Step {
        self.checkpoint()?;
        let dir = self.work();
        fs::DirBuilder::new()
            .mode(0o755)
            .create(&dir)
            .map_err(|_| "state_write_failed")?;
        private_json(self.active(), active).map_err(|_| "state_write_failed")?;
        if debug {
            let log = dir.join("nfqws.debug");
            replace(&log, b"", 0o666).map_err(|_| "state_write_failed")?;
        }
        let path = dir.join("probe.nft");
        let src = v["target"]["route"].s("prefsrc");
        let ip = active.s("ip");
        let tune = rules.len() > 1;
        for individual in [false, true] {
            let batch = self.script(&ip, rules, &src, individual);
            replace(&path, batch.as_bytes(), 0o600).map_err(|_| "state_write_failed")?;
            let quiet_before = self.quiet_queues();
            if !individual {
                v["teardown"] = json!({"quiet_before_creation":quiet_before});
            }
            if !quiet_before.on("quiet") {
                return Err("production_queue_busy");
            }
            self.checkpoint()?;
            if tune {
                v["isolation"]["synack_counters"] = if individual { "rules" } else { "map" }.into();
            }
            if quiet("nft", &["-f", &path.to_string_lossy()]) {
                break;
            }
            if !tune || individual || table_state(TABLE) != "absent" {
                return Err("nft_setup_failed");
            }
        }
        let handles: Vec<_> = table(TABLE)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|row| {
                let r = &row["rule"];
                r.is_object().then(
                    || json!({"chain":r["chain"],"handle":r["handle"],"comment":r["comment"]}),
                )
            })
            .collect();
        v["isolation"]["rules"] = Value::Array(handles);
        self.event("T1", "temporary nft table created", Value::Null);
        self.checkpoint()
    }
    pub(super) fn finish(
        &mut self,
        v: &mut Value,
        run: Run,
        active: &Value,
        result: Step,
        tune: bool,
    ) -> bool {
        if !v["teardown"].is_object() {
            v["teardown"] = json!({});
        }
        v["cleanup"] = self.cleanup(Some(active), Some(&mut v["teardown"]));
        let after = self.snapshot(&run.ip).1;
        let unchanged = run.before == after;
        v["production"] = json!({"before":run.before,"after":after,"unchanged":unchanged});
        if v["cleanup"]["verified"].on("clean") {
            self.event(
                "T8",
                "cleanliness verified",
                json!({"production_unchanged":unchanged}),
            );
        }
        let report = &v["teardown"];
        let hold = &report["hold"];
        let final_counters = &report["counters_at_removal"];
        let failure = result
            .err()
            .or_else(|| self.checkpoint().err())
            .or_else(|| {
                (!hold.is_null() && !hold.on("settled")).then_some("isolation_hold_timeout")
            });
        let invalid = if v["cleanup"]["status"] != "clean" {
            Some("cleanup_unverified")
        } else if !unchanged {
            Some("production_changed")
        } else if final_counters.is_null() {
            Some("counters_unavailable")
        } else if final_counters["unexpected"]["packets"] != 0 {
            Some("unexpected_probe_packets")
        } else {
            None
        };
        if let Some(why) = failure.or(invalid) {
            let state = if why == "interrupted" {
                "interrupted"
            } else if tune
                && invalid.is_none()
                && matches!(why, "target_unreachable" | "ip_blocked" | "clock_problem")
            {
                "inconclusive"
            } else {
                "failed"
            };
            status(v, state, why);
            return false;
        }
        if tune
            && v.items("probes").iter().any(|p| {
                p["resolved_ip"] != run.ip || !p["remote_ip"].is_null() && p["remote_ip"] != run.ip
            })
        {
            status(v, "inconclusive", "target_ip_mismatch");
            return false;
        }
        if !report["quiet_before_removal"].is_null() && !report["quiet_before_removal"].on("quiet")
        {
            v["warning"] = "production_queue_busy_at_removal".into();
        }
        true
    }
}

impl Trial<'_> {
    pub(super) fn single(&mut self, args: &[&str], v: &mut Value) {
        let n = match arg(args, 3) {
            "" => 3,
            s => decimal(s).unwrap_or_default(),
        };
        if !(1..=5).contains(&n) {
            reject(v, "invalid_count");
            return;
        }
        let Some(entry) = self.catalog.find(arg(args, 1)) else {
            reject(v, "unknown_candidate");
            return;
        };
        let c = self.catalog.validate(entry);
        for k in ["id", "rank", "nfqws_opt", "state", "reason"] {
            v["candidate"][k] = c[k].clone();
        }
        if c["state"] != "supported" {
            status(v, "unsupported", &c.s("reason"));
            return;
        }
        let candidate = !c.s("nfqws_opt").is_empty();
        match args.get(6) {
            Some(&"handshake") if !candidate => v["handshake"] = true.into(),
            Some(_) => {
                reject(v, "invalid_mode");
                return;
            }
            None => {}
        }
        let Some(run) = self.preflight(v, arg(args, 2), arg(args, 4), arg(args, 5), false) else {
            return;
        };
        let debug = candidate && env_or("PROKOP_AUTOTUNE_NFQWS_DEBUG", "") == "1";
        let entry = candidate.then(|| self.entry(&c, self.queue, debug));
        let active = json!({"table":TABLE,"nfqws":entry.iter().map(Entry::record).collect::<Vec<_>>(),"ip":run.ip});
        let limit = if candidate && self.enabled() {
            providers::queue::limits(&c.s("provider"), &c.s("nfqws_opt")).tcp
        } else {
            None
        };
        let rules = [Spec::new(
            "",
            candidate.then_some(self.queue),
            [FIRST, LAST],
            limit,
        )];
        let result = self
            .begin(v, &active, &rules, debug)
            .and_then(|_| self.measure_single(&run, v, entry.as_ref(), n, debug));
        if self.finish(v, run, &active, result, false) {
            v["status"] = "completed".into();
        }
        v["summary"] = summary(v.items("probes"));
    }
    fn measure_single(
        &mut self,
        run: &Run,
        v: &mut Value,
        entry: Option<&Entry>,
        count: u64,
        debug: bool,
    ) -> Step {
        if let Some(e) = entry {
            let (pid, listener) = self.start(e)?;
            self.event(
                "T2",
                "temporary nfqws started",
                json!({"pid":pid,"queue_portid":listener["portid"]}),
            );
        }
        self.checkpoint()?;
        let q0 = self.listener(self.queue);
        self.event("T3", "probe begins", Value::Null);
        let mut prev = counters().ok_or("counters_unavailable")?;
        packets(&prev, "synack")?;
        for _ in 0..count {
            self.checkpoint()?;
            let mut p = probe::run(
                &json!({"host":run.host,"ip":run.ip,"port_range":PORTS,"handshake":v.on("handshake")}),
            );
            let after = counters().ok_or("counters_unavailable")?;
            if p["class"] == "local_port_unavailable" {
                return Err("local_port_unavailable");
            }
            probe::handshake(&mut p, Some(delta(&prev, &after, "synack")?));
            array(&mut v["probes"]).push(p);
            prev = after;
        }
        v["counters"] = counters().ok_or("counters_unavailable")?;
        if let Some(e) = entry {
            let q1 = self.listener(self.queue);
            let packets_queued = queued(&q0, &q1);
            v["counters"]["queue"] = json!({"id_sequence_before":q0["id_sequence"],"id_sequence_after":q1["id_sequence"],
                "packets_queued":packets_queued,"dropped":q1["dropped"],"user_dropped":q1["user_dropped"]});
            self.event(
                "T4",
                &format!("queue {} received probe", self.queue),
                json!({"packets_queued":packets_queued}),
            );
            e.status()?;
            if packets_queued.ok_or("candidate_bypassed")?
                < packets(&v["counters"], "probe").map_err(|_| "candidate_bypassed")?
            {
                return Err("candidate_bypassed");
            }
        }
        self.event("T5", "probe result", summary(v.items("probes")));
        if debug {
            let data = read(self.work().join("nfqws.debug"));
            let lines: Vec<_> = data.trim().split('\n').collect();
            v["nfqws_debug"] = json!(&lines[lines.len().saturating_sub(80)..]);
        }
        Ok(())
    }
}
