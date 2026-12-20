//! Validate both the intended configuration and what the kernel and the
//! running supervisor actually see. A source-filtered rule needs a marked
//! probe, since the router is not necessarily an allowed client.
use super::*;
const N: usize = 3;
#[derive(Default)]
struct Check(Vec<Value>);
impl Check {
    fn add(&mut self, name: &str, ok: bool, detail: impl Into<Value>) {
        self.0
            .push(json!({"name":name,"ok":ok,"detail":detail.into()}));
    }
    fn ok(&self) -> bool {
        self.0.iter().all(|c| c["ok"] == true)
    }
    fn finish(self, traffic: Value, interrupted: bool) -> Value {
        let mut result = json!({"ok":self.ok()&&!interrupted,"checks":self.0,"traffic":traffic});
        if interrupted {
            result["interrupted"] = true.into();
        }
        result
    }
}
fn ports_free() -> bool {
    let range = read(env_or(
        "PROKOP_AUTOTUNE_PORT_RANGE_FILE",
        "/proc/sys/net/ipv4/ip_local_port_range",
    ));
    let mut f = range.split_ascii_whitespace();
    matches!((f.next().and_then(decimal),f.next().and_then(decimal),f.next()),(Some(lo),Some(hi),None)if lo<=hi&&(LAST<lo||FIRST>hi))
}
fn mark(ip: &str, mark: u64, limit: Option<u64>) -> bool {
    let tuple = format!("ip daddr {ip} tcp dport 443 tcp sport {PORTS} meta mark 0x00000000");
    let mut script=format!("create table inet {VERIFY}\nadd chain inet {VERIFY} premark {{ type route hook output priority mangle - 2; policy accept; }}\n");
    if let Some(n) = limit {
        let count = if n == 1 { "1".into() } else { format!("1-{n}") };
        script.push_str(&format!("add rule inet {VERIFY} premark {tuple} ct original packets {count} counter comment \"rule_mark_queued\"\n"));
    }
    script.push_str(&format!("add rule inet {VERIFY} premark {tuple} meta mark set 0x{mark:08x} counter accept comment \"rule_mark\"\n"));
    let Ok(mut child) = command("nft", &["-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let written = child
        .stdin
        .take()
        .is_some_and(|mut input| input.write_all(script.as_bytes()).is_ok());
    child.wait().is_ok_and(|s| s.success()) && written && table_state(VERIFY) == "present"
}
fn counter(listing: &[Value], comment: &str) -> Option<u64> {
    listing
        .iter()
        .map(|r| &r["rule"])
        .filter(|r| r["comment"] == comment)
        .flat_map(|r| r.items("expr"))
        .find_map(|e| e["counter"]["packets"].as_u64())
}
fn delta(before: Option<u64>, after: Option<u64>) -> Option<u64> {
    after?.checked_sub(before?)
}
#[derive(Default)]
struct Rule {
    packets: Option<u64>,
    limit: Option<u64>,
}
fn queue_rule(table: &str, owner: &Value) -> Option<Rule> {
    let mark = owner["mark_value"].as_u64()?;
    let q = owner["queue"].as_u64()?;
    for row in listing(&["-j", "list", "chain", "inet", table, "mangle_output"])? {
        let (mut marked, mut tcp, mut queued) = (false, false, false);
        let mut info = Rule::default();
        let mut unknown = false;
        for e in row["rule"].items("expr") {
            let m = &e["match"];
            let l = &m["left"];
            let r = &m["right"];
            if m["op"].is_null() || m["op"] == "==" {
                if r == mark {
                    marked |= l["meta"]["key"] == "mark"
                        || matches!(l.items("&"),[a,b] if a["meta"]["key"]=="mark"&&b.as_u64().is_some_and(|mask|mask&mark==mark));
                }
                tcp |= l["meta"]["key"] == "l4proto" && r == "tcp";
            }
            if l["ct"]["key"] == "packets" && l["ct"]["dir"] == "original" {
                info.limit = if r == 1 {
                    Some(1)
                } else if matches!(r.items("range"),[a,_] if a==1) {
                    r["range"][1].as_u64().filter(|n| *n > 0)
                } else {
                    None
                };
                unknown |= info.limit.is_none();
            }
            queued |= e["queue"]["num"] == q;
            if let Some(n) = e["counter"]["packets"].as_u64() {
                info.packets = Some(n);
            }
        }
        if marked && tcp && queued {
            return (!unknown).then_some(info);
        }
    }
    None
}
fn unavailable(probes: &[Value]) -> bool {
    let proven = |p: &Value| {
        select::network_failure(p) && !(p["curl_exit_code"] == 28 && p["syn_acks"].is_null())
    };
    probes.iter().any(|p| p["class"] != "success")
        && probes.iter().all(|p| p["class"] == "success" || proven(p))
}
fn successes(probes: &[Value]) -> usize {
    probes.iter().filter(|v| v["class"] == "success").count()
}
fn fields(p: &Value) -> Value {
    json!({"class":p["class"],"connect":p["connect"],"http_status":p["http_status"],"remote_ip":p["remote_ip"],
        "time_appconnect_ms":p["time_appconnect_ms"],"curl_exit_code":p["curl_exit_code"]})
}
impl Apply<'_> {
    fn series(&self, opts: &Value) -> Option<Vec<Value>> {
        let mut out = Vec::with_capacity(N);
        for i in 0..2 {
            if i == 1 && successes(&out) != N - 1 {
                break;
            }
            for _ in 0..N {
                if self.interrupt.stopped() {
                    return None;
                }
                out.push(probe::run(opts));
            }
        }
        Some(out)
    }
    fn objects(&self, watches: &Value, sections: &[Value], name: &str) -> &'static str {
        let config = policy::load(sections);
        let mut unknown = false;
        let Some(watches) = watches.as_object() else {
            return "unknown";
        };
        for (id, key) in watches {
            let Some(t) = plan::watched(&config, id) else {
                return "unknown";
            };
            if *key != watch::identity(t) {
                return "unknown";
            }
            let host = t.s("host");
            let dns = probe::production_dns(&host);
            if !dns.on("fakeip") {
                return "unknown";
            }
            let o = self.owner(sections, &host, &dns.s("ip"), true);
            if !o.on("decided")
                || o["kind"] != "zapret"
                || o["section"] != name
                || o.on("source_scoped")
            {
                return "unknown";
            }
            match watch::sample(t, false)["status"].as_str() {
                Some("failure") => return "failure",
                Some("success") => {}
                _ => unknown = true,
            }
        }
        if unknown {
            "unknown"
        } else {
            "success"
        }
    }
    pub(super) fn verify(&self, p: &Value, expected: &str, traffic: bool) -> Value {
        let mut checks = Check::default();
        let sections = current_config();
        let target = &p["target"];
        let name = p["owner"].s("section");
        let s = section(&sections, &name);
        checks.add(
            "rule_strategy",
            s.is_some_and(|s| normalize(&s["options"].s("nfqws_opt")) == normalize(expected)),
            s.is_none().then_some("rule missing"),
        );
        let owner = self.owner(&sections, &target.s("host"), &target.s("ip"), true);
        let detail = if owner.on("decided") {
            format!(
                "{}:{}",
                owner.s("kind"),
                owner.opt("section", &owner.s("outbound"))
            )
        } else {
            owner.s("reason")
        };
        checks.add(
            "rule_owns_target",
            owner.on("decided")
                && owner["kind"] == "zapret"
                && owner["section"] == name
                && owner["queue"] == p["owner"]["queue"],
            detail,
        );
        let runtime = tool(&mut optional_module(
            self.router,
            "PROKOP_AUTOTUNE_ZAPRET_RUNTIME",
            "providers/zapret/runtime",
            &["status"],
        ));
        let count = runtime.number("expected_process_count", 0);
        let running = runtime.number("running_process_count", 0);
        let supervisors = runtime.number("supervisor_process_count", 0);
        checks.add(
            "zapret_runtime_ready",
            runtime.on("ready")
                && !runtime.on("conflict")
                && count > 0
                && running == count
                && supervisors == count,
            if runtime.is_object() {
                format!("{running}/{count} running, {supervisors} supervisors")
            } else {
                "status unavailable".into()
            },
        );
        let pid = PathBuf::from(self.catalog.constants.s("ZAPRET_CHILD_PID_DIR"))
            .join(format!("{name}.pid"));
        let saved = process::Identity::load(pid);
        let queue = p["owner"].number("queue", 0) as u64;
        let args = self.effective(expected);
        let q = format!("--qnum={queue}");
        let mark = format!(
            "--dpi-desync-fwmark={}",
            self.catalog.constants.s("ZAPRET_DESYNC_MARK")
        );
        let mut argv = vec!["nfqws", &q, &mark];
        argv.extend(args.split_ascii_whitespace());
        let matches = saved
            .as_ref()
            .is_some_and(|id| id.matches("nfqws", &argv, true, true));
        checks.add(
            "nfqws_arguments",
            matches,
            saved.is_none().then_some("process missing"),
        );
        let listener = self.listener(queue);
        checks.add(
            "queue_owner",
            saved.is_some_and(|id| listener["portid"] == id.pid),
            listener.is_null().then_some("queue unbound"),
        );
        let guards = self.guards();
        checks.add("no_guard", guards.is_empty(), guards.join(","));
        checks.add(
            "no_snapshot_operation",
            !snapshots::busy(self.router),
            Value::Null,
        );
        let action = self.service_action();
        checks.add("no_service_action", action.is_none(), action);
        checks.add(
            "no_probe_table",
            table_state(TABLE) == "absent",
            Value::Null,
        );
        if !traffic || !checks.ok() {
            return checks.finish(Value::Null, false);
        }
        self.traffic(p, &owner, &sections, checks)
    }
}

impl Apply<'_> {
    fn traffic(&self, p: &Value, owner: &Value, sections: &[Value], mut checks: Check) -> Value {
        let target = &p["target"];
        let ip = target.s("ip");
        let host = target.s("host");
        let scoped = owner.on("source_scoped");
        if scoped {
            let available = probe::ipv4(&ip)
                && owner["mark_value"].is_u64()
                && ports_free()
                && self.remove_verify();
            checks.add(
                "verify_path_available",
                available,
                "pinned address, rule mark, free probe ports, no leftover table",
            );
            if !available {
                return checks.finish(Value::Null, false);
            }
        }
        let queue = owner.number("queue", 0) as u64;
        let q0 = self.listener(queue);
        let before = queue_rule(&self.prod, &p["owner"]).unwrap_or_default();
        let created = scoped && mark(&ip, owner.number("mark_value", 0) as u64, before.limit);
        let probes = if !scoped {
            self.series(&json!({"host":host,"production":true}))
        } else if created {
            self.series(&json!({"host":host,"ip":ip,"port_range":PORTS}))
        } else {
            Some(vec![])
        };
        let rules = if created {
            table(VERIFY).unwrap_or_default()
        } else {
            vec![]
        };
        let marked = counter(&rules, "rule_mark");
        let queued = if before.limit.is_some() {
            counter(&rules, "rule_mark_queued")
        } else {
            marked
        };
        let q1 = self.listener(queue);
        let after = queue_rule(&self.prod, &p["owner"]).unwrap_or_default();
        let packets = if q0["portid"] == q1["portid"] {
            delta(q0["id_sequence"].as_u64(), q1["id_sequence"].as_u64())
        } else {
            None
        };
        let matched = delta(before.packets, after.packets);
        if created {
            for _ in 0..number_env("PROKOP_AUTOTUNE_VERIFY_SETTLE", 10) {
                if self.sockets(&ip).active == 0 {
                    break;
                }
                pause();
            }
        }
        let removed = !scoped || self.remove_verify();
        let Some(probes) = probes.filter(|_| !self.interrupt.stopped()) else {
            return checks.finish(Value::Null, true);
        };
        let n = successes(&probes);
        let stable = select::stability(n, probes.len());
        let mut t = json!({"probes":probes.iter().map(fields).collect::<Vec<_>>(),"stability":stable,"network_unavailable":unavailable(&probes),
           "queue_packets":packets,"queue_rule_packets":matched});
        if scoped {
            t["mode"] = "rule_mark".into();
            t["marked_packets"] = marked.into();
            t["queue_limit"] = before.limit.into();
            t["queued_marked_packets"] = queued.into();
            checks.add("verify_path_created", created, Value::Null);
        }
        checks.add(
            "traffic_transport",
            stable == "stable",
            format!("{n}/{}", probes.len()),
        );
        if scoped {
            checks.add(
                "traffic_rule_mark",
                marked.is_some_and(|m| m >= N as u64),
                format!("{} marked packets", t.s("marked_packets")),
            );
        } else {
            checks.add(
                "traffic_sing_box_path",
                probes.iter().all(|p| routing::fakeip(&p.s("remote_ip"))),
                "FakeIP answers",
            );
        }
        let need = if scoped {
            queued.filter(|q| *q >= N as u64 && marked.is_some_and(|m| *q <= m))
        } else {
            Some(N as u64)
        };
        checks.add(
            "traffic_dpi_queue",
            need.is_some_and(|q| {
                packets.is_some_and(|v| v >= q) && matched.is_some_and(|v| v >= q)
            }),
            format!(
                "queue {}, rule {} packets",
                t.s("queue_packets"),
                t.s("queue_rule_packets")
            ),
        );
        if scoped {
            checks.add("verify_path_removed", removed, Value::Null);
        } else {
            let path = self.path_probe(&host, &singbox(sections));
            if path.on("interrupted") {
                return checks.finish(t, true);
            }
            if target["watch"].is_object() {
                let result = self.objects(&target["watch"], sections, &owner.s("section"));
                t["application"] = result.into();
                checks.add("application_transfer", result == "success", result);
            }
            let chains = path.list("chains");
            checks.add(
                "traffic_rule_path",
                path.on("ok") && path["network"] == "tcp" && chains.contains(&owner.s("outbound")),
                if path.on("ok") {
                    chains.join(",")
                } else {
                    path.s("reason")
                },
            );
            t["path"] = path;
        }
        checks.finish(t, false)
    }
}
