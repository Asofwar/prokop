use super::*;
use std::fmt::Write as _;
fn target() -> Option<String> {
    for item in table(TABLE)? {
        for expr in item["rule"].items("expr") {
            let m = &expr["match"];
            let field = &m["left"]["payload"];
            if field["protocol"] == "ip" && field["field"] == "daddr" && probe::ipv4(&m.s("right"))
            {
                return Some(m.s("right"));
            }
        }
    }
    None
}
fn sport(r: &Value) -> Option<[u64; 2]> {
    for expr in r.items("expr") {
        let m = &expr["match"];
        let field = &m["left"]["payload"];
        if field["protocol"] != "tcp" || field["field"] != "sport" {
            continue;
        }
        let ports = if let Some(p) = m["right"].as_u64() {
            [p, p]
        } else {
            let [lo, hi] = m["right"].items("range") else {
                return None;
            };
            [lo.as_u64()?, hi.as_u64()?]
        };
        return (ports[0] >= FIRST && ports[0] <= ports[1] && ports[1] <= LAST).then_some(ports);
    }
    None
}
impl Trial<'_> {
    fn release(&self, ip: &str) -> Option<&'static str> {
        let mut script = String::new();
        let (mut plain, mut sliced) = (0, 0);
        for row in table(TABLE)? {
            let r = &row["rule"];
            if r["chain"] != "output" {
                continue;
            }
            let comment = r["comment"].as_str().unwrap_or("");
            let Some(kind) = render::kind(comment) else {
                continue;
            };
            let suffix = render::comment_id(comment);
            if suffix.is_some() {
                sliced += 1;
            } else {
                plain += 1;
            }
            if kind == "released" {
                continue;
            }
            let ports = if suffix.is_some() {
                sport(r)?
            } else {
                [FIRST, LAST]
            };
            let name = suffix.map_or_else(|| "released".into(), |id| format!("released:{id}"));
            let rule = json!({"comment":name,"tuple":{"daddr":ip,"dport":443,"sport":ports},"mark":self.mark_value(),"verdict":"accept"});
            writeln!(
                script,
                "replace rule inet {TABLE} output handle {} {}",
                r["handle"].as_u64()?,
                self.render(&rule)
            )
            .ok()?;
        }
        if !counters::layout(plain, sliced) {
            return None;
        }
        if script.is_empty() {
            return Some("already_released");
        }
        let dir = self.work();
        if !dir.exists() {
            fs::DirBuilder::new().mode(0o755).create(&dir).ok()?;
        }
        if !fs::symlink_metadata(&dir).ok()?.is_dir() {
            return None;
        }
        let file = dir.join("release.nft");
        replace(&file, script.as_bytes(), 0o600).ok()?;
        let ok = quiet("nft", &["-f", &file.to_string_lossy()]);
        let _ = fs::remove_file(file);
        ok.then_some("released")
    }
    fn drain(&self, ip: &str, queued: bool) -> Value {
        let timeout = number_env("PROKOP_AUTOTUNE_DRAIN_TIMEOUT", 3);
        let mut waited = 0;
        loop {
            let closing = self.sockets(ip).active;
            let pending: u64 = if queued {
                self.run_queues()
                    .iter()
                    .map(|q| q.number("total", 0) as u64)
                    .sum()
            } else {
                0
            };
            let settled = closing == 0 && pending == 0;
            if settled || waited >= timeout || self.interrupt.stopped() {
                return json!({"settled":settled,"waited_s":waited,"closing_sockets":closing,"queue_pending":pending});
            }
            pause();
            waited += 1;
        }
    }
    fn hold(&self, ip: &str) -> Value {
        // Even a cancelled run must retain its route until TIME_WAIT is
        // over. If it expires, a later cleanup can safely retry.
        let timeout = number_env("PROKOP_AUTOTUNE_HOLD_TIMEOUT", 300);
        let mut waited = 0u64;
        loop {
            let n = self.sockets(ip).total;
            if n == 0 || waited >= timeout {
                return json!({"settled":n==0,"waited_s":waited,"sockets":n});
            }
            if waited.is_multiple_of(5) {
                progress(
                    "holding",
                    json!({"waited_s":waited,"timeout_s":timeout,"sockets":n}),
                );
            }
            pause();
            waited += 1;
        }
    }
    pub(super) fn verify_clean(&self) -> Value {
        let found = self.orphans();
        let table = table_state(TABLE) == "absent";
        let queues = self.run_queues().is_empty();
        let removed = !self.active().exists()
            && self.entries(&Value::Null).is_empty()
            && !self.work().exists();
        let mut v = json!({"table_absent":table,"queue_absent":queues,"process_absent":found.is_empty(),"state_removed":removed,
                        "clean":table&&queues&&found.is_empty()&&removed});
        if !found.is_empty() {
            v["blocking_nfqws"] = Value::Array(found);
        }
        v
    }
    fn discard(&self, entries: &[Entry]) {
        for e in entries {
            let _ = fs::remove_file(&e.path);
        }
        let dir = self.work();
        if fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
                let _ = fs::remove_file(e.path());
            }
            let _ = fs::remove_dir(dir);
        }
        let _ = fs::remove_file(self.active());
    }
    pub(super) fn cleanup(&mut self, active: Option<&Value>, report: Option<&mut Value>) -> Value {
        let (ok, actions) = self.teardown(active, report);
        let verified = self.verify_clean();
        json!({"status":if ok&&verified.on("clean"){"clean"}else{"failed"},"actions":actions,"verified":verified})
    }
    pub(super) fn teardown(
        &mut self,
        active: Option<&Value>,
        report: Option<&mut Value>,
    ) -> (bool, Vec<String>) {
        let record = active.cloned().unwrap_or_else(|| read_json(self.active()));
        let entries = self.entries(&record);
        let state = table_state(TABLE);
        let mut actions: Vec<String> = vec![];
        let (mut ok, mut stopped) = (true, false);
        let mut ip = record.s("ip");
        if !probe::ipv4(&ip) {
            ip = if state == "present" {
                target().unwrap_or_default()
            } else {
                String::new()
            };
        }
        let reporting = report.is_some();
        let mut empty = json!({});
        let report = report.unwrap_or(&mut empty);
        if reporting && state == "present" {
            if !ip.is_empty() {
                report["drain"] = self.drain(&ip, !entries.is_empty());
            }
            report["counters_at_stop"] = counters::counters().unwrap_or_default();
        }
        if state != "absent" && !ip.is_empty() {
            let result = self.release(&ip);
            actions.push(format!("probe_rule:{}", result.unwrap_or("failed")));
            ok &= result.is_some();
        }
        for e in &entries {
            if !e.path.exists() {
                continue;
            }
            let outcome = self.stop(e);
            ok &= outcome != "failed";
            stopped |= matches!(outcome, "stopped" | "killed");
            actions.push(format!("pidfile:{outcome}"));
        }
        if stopped {
            for _ in 0..3 {
                if self.run_queues().is_empty() {
                    break;
                }
                pause();
            }
            self.event("T6", "temporary nfqws stopped", report["drain"].clone());
        }
        if state != "absent" {
            if ip.is_empty() {
                actions.push("hold:target_unknown".into());
            } else {
                report["hold"] = self.hold(&ip);
                actions.push(
                    if report["hold"].on("settled") {
                        "hold:settled"
                    } else {
                        "hold:timeout"
                    }
                    .into(),
                );
            }
            if !report["hold"].on("settled") {
                actions.push("table:kept".into());
                ok = false;
            } else {
                let quiet_before = self.quiet_queues();
                if reporting {
                    report["quiet_before_removal"] = quiet_before;
                    report["counters_at_removal"] = counters::counters().unwrap_or_default();
                }
                if quiet("nft", &["delete", "table", "inet", TABLE])
                    && table_state(TABLE) == "absent"
                {
                    actions.push("table:removed".into());
                    self.event("T7", "temporary table removed", report["hold"].clone());
                } else {
                    actions.push("table:remove_failed".into());
                    ok = false;
                }
            }
        }
        if ok && table_state(TABLE) == "absent" {
            self.discard(&entries);
        }
        (ok, actions)
    }
}
