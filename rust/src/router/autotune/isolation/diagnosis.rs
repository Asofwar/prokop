use super::*;
use counters::{counters, delta, packets};
use trial::Run;
fn kind(p: &Value) -> &'static str {
    let real = &p["real"];
    let neutral = &p["neutral"];
    let failed = |v: &Value| matches!(v["connect"].as_str(), Some("timeout" | "failed" | "reset"));
    let v12 = &p["tls12"];
    let v13 = &p["tls13"];
    match real["class"].as_str() {
        Some("clock_problem") => "clock_problem",
        Some("cert_mismatch") => "cert_mismatch",
        Some("transfer_cut") => "transfer_cut",
        Some("success") => "none",
        _ if failed(real) && failed(neutral) => "ip_block",
        _ if real["connect"] != "ok" => "unclear",
        _ if v12["class"] == "success"
            && v13.is_object()
            && v13["class"] != "local_unsupported"
            && v13["class"] != "success" =>
        {
            "tls12_only"
        }
        _ if v13["class"] == "success" && v12.is_object() && v12["class"] != "success" => {
            "tls13_only"
        }
        _ if neutral["tls"] == "ok"
            || matches!(
                neutral["class"].as_str(),
                Some("success" | "cert_mismatch" | "clock_problem")
            ) =>
        {
            "sni_block"
        }
        _ if neutral["connect"] == "ok" => "tls_block",
        _ => "unclear",
    }
}
impl Trial<'_> {
    pub(super) fn diagnose(&self, run: &Run, ports: &str, large: &Value) -> Step<Value> {
        let neutral = env_or("PROKOP_AUTOTUNE_NEUTRAL_SNI", "ya.ru");
        let mut all = json!({});
        let mut evidence = json!({});
        let mut probes = vec![];
        for key in ["real", "neutral", "tls12", "tls13"] {
            evidence[key] = Value::Null;
            if key != "real" && (all["real"]["class"] == "success" || self.interrupt.stopped()) {
                continue;
            }
            if key.starts_with("tls")
                && (all["real"]["connect"] != "ok"
                    || matches!(
                        all["real"]["class"].as_str(),
                        Some("clock_problem" | "cert_mismatch" | "transfer_cut")
                    ))
            {
                continue;
            }
            let mut options = match key {
                "real" => large.clone(),
                "neutral" => json!({"sni":neutral}),
                "tls12" => json!({"tls":"1.2"}),
                _ => json!({"tls":"1.3"}),
            };
            options["host"] = run.host.clone().into();
            options["ip"] = run.ip.clone().into();
            options["port_range"] = ports.into();
            let before = counters().ok_or("counters_unavailable")?;
            packets(&before, "synack:diag")?;
            let mut record = probe::run(&options);
            let after = counters().ok_or("counters_unavailable")?;
            if record["class"] == "local_port_unavailable" {
                return Err("local_port_unavailable");
            }
            probe::handshake(&mut record, Some(delta(&before, &after, "synack:diag")?));
            record["diagnosis"] = key.into();
            evidence[key] = record["class"].clone();
            probes.push(record.clone());
            all[key] = record;
        }
        Ok(json!({"type":kind(&all),"evidence":evidence,"probes":probes,"neutral_sni":neutral}))
    }
}

#[test]
fn verdicts_use_the_control_probe_and_tls_versions() {
    let probes = json!({
        "ok":{"class":"success","connect":"ok","tls":"ok"},
        "timeout":{"class":"connect_timeout","connect":"timeout"},
        "reset":{"class":"tcp_reset","connect":"ok","tls":"reset"},
        "cut":{"class":"transfer_cut","connect":"ok","tls":"ok"},
        "cert":{"class":"cert_mismatch","connect":"ok","tls":"failed"},
        "clock":{"class":"clock_problem","connect":"ok","tls":"failed"},
        "unsupported":{"class":"local_unsupported"}
    });
    for (real, neutral, tls12, tls13, expected) in [
        ("ok", "", "", "", "none"),
        ("timeout", "timeout", "", "", "ip_block"),
        ("timeout", "ok", "", "", "unclear"),
        ("reset", "ok", "reset", "reset", "sni_block"),
        ("reset", "cert", "reset", "reset", "sni_block"),
        ("reset", "reset", "reset", "reset", "tls_block"),
        ("reset", "reset", "ok", "reset", "tls12_only"),
        ("reset", "reset", "reset", "ok", "tls13_only"),
        ("reset", "reset", "ok", "unsupported", "tls_block"),
        ("cut", "", "", "", "transfer_cut"),
        ("cert", "", "", "", "cert_mismatch"),
        ("clock", "", "", "", "clock_problem"),
        ("", "", "", "", "unclear"),
    ] {
        let p = json!({"real":probes[real],"neutral":probes[neutral],"tls12":probes[tls12],"tls13":probes[tls13]});
        assert_eq!(kind(&p), expected, "{p}");
    }
}
