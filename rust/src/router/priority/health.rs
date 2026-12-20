use super::*;

#[derive(Default)]
pub(super) struct Health {
    pub quarantine: HashMap<String, u64>,
    verified: HashMap<String, u64>,
    pub observations: Value,
    pub app: HashMap<String, Value>,
}
fn u(v: &Value, key: &str) -> u64 {
    v[key].as_u64().unwrap_or_default()
}

fn record(verdict: &Value, time: u64) -> Value {
    let mut result = json!({"status":verdict["status"],"reason":verdict["reason"],"checked":time,"at":now().as_secs(),
        "bytes":verdict["bytes"],"seconds":verdict["seconds"],"http_code":verdict["http_code"]});
    if !matches!(
        verdict["status"].as_str(),
        Some("success" | "failure" | "inconclusive")
    ) {
        result["status"] = "inconclusive".into();
        result["reason"] = "no_verdict".into()
    }
    result
}
fn observe(observation: &mut Value, check: &Value, node: &Value) {
    for (field, src) in [
        ("app_check", "status"),
        ("app_check_reason", "reason"),
        ("app_checked_uptime", "checked"),
        ("app_checked_at", "at"),
        ("app_bytes", "bytes"),
        ("app_seconds", "seconds"),
    ] {
        observation[field] = node[src].clone()
    }
    observation["app_check_mode"] = check["mode"].clone()
}

impl Health {
    fn stable(&mut self, g: &Group, tag: &str, probes: &mut impl Probes, time: u64) -> bool {
        let policy = &g.app["stable"];
        let node = self
            .app
            .entry(tag.into())
            .or_insert_with(|| json!({"failures":0,"successes":0,"blocked":false,"until":0}));
        if time >= u(node, "until")
            && (node["checked"].is_null()
                || time.saturating_sub(u(node, "checked")) >= u(policy, "interval"))
        {
            let mut verdict = probes.app(g, tag);
            if verdict["curl_exit"] == 63 {
                verdict["status"] = "inconclusive".into();
                verdict["reason"] = "size_limit".into()
            } else if verdict["reason"] == "http_status"
                && matches!(
                    verdict["http_code"].as_str(),
                    Some("401" | "403" | "404" | "410" | "429")
                )
            {
                verdict["status"] = "inconclusive".into();
                verdict["reason"] = "target_unavailable".into()
            }
            if let Some(fields) = record(&verdict, time).as_object() {
                for (key, v) in fields {
                    node[key] = v.clone()
                }
            }
            for (key, outcome) in [("failures", "failure"), ("successes", "success")] {
                node[key] = if node["status"] == outcome {
                    u(node, key) + 1
                } else {
                    0
                }
                .into()
            }
            if g.app["mode"] == "enforce"
                && node["status"] == "failure"
                && (node["blocked"] == true || u(node, "failures") >= u(policy, "failures"))
            {
                node["blocked"] = true.into();
                node["until"] = time.saturating_add(u(policy, "quarantine")).into()
            }
            if u(node, "successes") >= u(policy, "recovery") {
                node["blocked"] = false.into()
            }
            if node["status"] != "success" {
                report(
                    if node["blocked"] == true {
                        "warn"
                    } else {
                        "info"
                    },
                    &format!(
                        "application check of {tag} in {}: {} ({}), failures: {}",
                        g.tag,
                        node.s("status"),
                        node.s("reason"),
                        node.s("failures")
                    ),
                )
            }
        }
        let obs = &mut self.observations[tag];
        observe(obs, &g.app, node);
        for key in ["http_code", "failures", "successes", "blocked"] {
            obs[format!("app_{key}")] = node[key].clone()
        }
        obs["app_quarantine_until_uptime"] = if u(node, "until") > time {
            node["until"].clone()
        } else {
            Value::Null
        };
        if node["blocked"] == true {
            obs["reason"] = "app_check_failed".into();
            return false;
        }
        true
    }
    fn application(&mut self, g: &Group, tag: &str, probes: &mut impl Probes, time: u64) -> bool {
        if g.app.is_null() {
            return true;
        }
        if g.app["stable"].is_object() {
            return self.stable(g, tag, probes, time);
        }
        let fresh = self.app.get(tag).is_some_and(|v| {
            let ttl = if v["status"] == "inconclusive" {
                QUARANTINE
            } else {
                RECHECK
            };
            time.saturating_sub(u(v, "checked")) < ttl
        });
        if !fresh {
            let result = record(&probes.app(g, tag), time);
            let reason = result.s("reason");
            if result["status"] == "failure" {
                let enforce = g.app["mode"] == "enforce";
                let msg = if enforce {
                    "skipping it for 60 s"
                } else {
                    "observe mode, the choice is not changed"
                };
                report(if enforce{"warn"}else{"info"},&format!("node {tag} of {} failed the application check of rule {} ({reason}); {msg}",g.tag,g.app.s("section")))
            } else if result["status"] == "inconclusive" {
                report("info",&format!("application check of node {tag} of {} did not run ({reason}); the node is judged by its delay check",g.tag))
            }
            self.app.insert(tag.into(), result);
        }
        let last = &self.app[tag];
        let obs = &mut self.observations[tag];
        observe(obs, &g.app, last);
        if last["status"] != "failure" || g.app["mode"] != "enforce" {
            return true;
        }
        self.app.remove(tag);
        obs["reason"] = "app_check_failed".into();
        self.quarantine
            .insert(tag.into(), time.saturating_add(QUARANTINE));
        false
    }
    pub fn check(
        &mut self,
        g: &Group,
        tag: &str,
        probes: &mut impl Probes,
        time: u64,
    ) -> Option<u64> {
        if (g.payload || g.app["mode"] == "enforce")
            && self.quarantine.get(tag).is_some_and(|until| *until > time)
        {
            return None;
        }
        let delay = probes.delay(g, tag);
        self.observations[tag] = json!({"delay":delay.unwrap_or_default(),"handshake":delay.is_some(),"checked_uptime":time,
            "payload":if g.payload{"pending"}else{"disabled"},"reason":if delay.is_some(){""}else{"handshake_failed"}});
        let delay = delay?;
        if g.payload {
            let recent = self
                .verified
                .get(tag)
                .copied()
                .filter(|checked| time.saturating_sub(*checked) < RECHECK);
            let observation = &mut self.observations[tag];
            if recent.is_none() {
                if !probes.payload(g, tag) {
                    observation["payload"] = "failed".into();
                    observation["reason"] = "payload_failed".into();
                    self.verified.remove(tag);
                    self.quarantine
                        .insert(tag.into(), time.saturating_add(QUARANTINE));
                    report("warn",&format!("node {tag} of {} answers but did not pass the payload download; skipping it for {QUARANTINE} s",g.tag));
                    return None;
                }
                self.verified.insert(tag.into(), time);
            }
            observation["payload"] = "passed".into();
            observation["payload_checked_uptime"] = recent.unwrap_or(time).into();
        }
        self.application(g, tag, probes, time).then_some(delay)
    }
}
