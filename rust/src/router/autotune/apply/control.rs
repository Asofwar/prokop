//! A timeout alone cannot distinguish a broken path from a failed TLS
//! attempt. Repeat a direct handshake after rollback and check a witness
//! before blaming local connectivity.
use super::*;
fn unknown(why: &str) -> Value {
    json!({"verdict":"unknown","reason":why})
}
fn set_verdict(v: &mut Value, state: &str, why: Option<&str>) {
    v["verdict"] = state.into();
    v["reason"] = why.into();
}
impl Apply<'_> {
    fn control(&self, p: &Value, ip: &str) -> Value {
        let Some(lock) = self.lock.as_ref().filter(|_| probe::public(ip)) else {
            return unknown("control_unavailable");
        };
        let t = &p["target"];
        let mut command = optional_module(
            self.router,
            "PROKOP_AUTOTUNE_ISOLATION",
            "autotune/isolation",
            &[
                "run",
                "direct",
                &t.s("host"),
                "3",
                &t.s("resolver"),
                ip,
                "handshake",
            ],
        );
        let r = tool(command.env("PROKOP_AUTOTUNE_LOCK_OWNER", &lock.owner.name));
        if self.interrupt.stopped() {
            return json!({"verdict":"unknown","reason":"interrupted","interrupted":true});
        }
        if !r.is_object() {
            return unknown("control_failed");
        }
        let mut v =
            json!({"verdict":"unknown","reason":reason(&r),"syn_acks":null,"successes":null});
        if r["status"] == "unsupported"
            && r["reason"] == "isolation_unavailable"
            && r["isolation"]["unavailable"] == "route_unavailable"
        {
            set_verdict(&mut v, "down", Some("route_unavailable"));
            return v;
        }
        let probes = r.items("probes");
        if r["status"] != "completed" || !r["reason"].is_null() || probes.is_empty() {
            return v;
        }
        let ok = probes.iter().filter(|p| p["class"] == "success").count();
        let acks = probes
            .iter()
            .filter_map(|p| p["syn_acks"].as_u64())
            .fold(0u64, u64::saturating_add);
        v["successes"] = ok.into();
        v["syn_acks"] = acks.into();
        v["resets"] = probes
            .iter()
            .filter(|p| p["class"] == "tcp_reset")
            .count()
            .into();
        if ok > 0 || acks > 0 {
            set_verdict(&mut v, "up", None);
        } else if probes.iter().all(|p| p["syn_acks"].is_u64()) {
            set_verdict(&mut v, "down", Some("no_syn_ack"));
        }
        v
    }
    fn witness(&self, p: &Value) -> Value {
        let t = &p["target"];
        let mut v = self.control(p, &t.s("ip"));
        if v["verdict"] != "down" || v["reason"] == "route_unavailable" {
            return v;
        }
        let ip = t.s("resolver");
        if !probe::public(&ip) || t["ip"] == ip {
            set_verdict(&mut v, "unknown", Some("witness_unavailable"));
            return v;
        }
        let w = self.control(p, &ip);
        v["witness"] =
            json!({"verdict":w["verdict"],"reason":w["reason"],"syn_acks":w["syn_acks"]});
        if w.on("interrupted") {
            set_verdict(&mut v, "unknown", Some("interrupted"));
            v["interrupted"] = true.into();
        } else if w["verdict"] == "up" || w.number("resets", 0) > 0 {
            set_verdict(&mut v, "up", Some("target_unreachable"));
        } else if w["verdict"] != "down" {
            set_verdict(
                &mut v,
                "unknown",
                Some(&format!("witness_{}", w.opt("reason", "unknown"))),
            );
        }
        v
    }
    pub(super) fn settle(&self, p: &Value, t: &mut Value) -> bool {
        if !t.is_object()
            || t["stability"] == "stable"
            || t.on("network_unavailable")
            || table_state(VERIFY) != "absent"
        {
            return true;
        }
        let v = self.witness(p);
        if v["verdict"] == "down" {
            t["network_unavailable"] = true.into();
        }
        let done = !v.on("interrupted");
        t["control"] = v;
        done
    }
}
