use super::*;
pub(super) struct Candidate {
    pub content: String,
    pub hash: String,
}
pub(super) fn temporary(kind: &str, content: &str) -> Option<Temp> {
    let prefix = tmp_prefix(kind);
    let path = output("mktemp", &[&format!("{prefix}.XXXXXX")])
        .trim()
        .to_owned();
    if !path
        .strip_prefix(&prefix)
        .and_then(|s| s.strip_prefix('.'))
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return None;
    }
    let tmp = Temp(path);
    replace(Path::new(&tmp.0), content.as_bytes(), 0o600).ok()?;
    Some(tmp)
}
pub(super) fn normalize(raw: &str) -> String {
    providers::validation::normalize(raw, "")
}
fn safe_name(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}
#[cfg(feature = "legacy-tests")]
// The 2.x harness uses a blocking fake command for signal and failure tests.
fn injected_candidate(
    cli: &str,
    raw: &str,
    name: &str,
    opt: &str,
) -> std::result::Result<(String, String), &'static str> {
    const PACKAGE: &str = "prokop_autotune";
    let dir = TempDir::new(&tmp_prefix("uci")).map_err(|_| "tempdir_unavailable")?;
    let file = dir.0.join(PACKAGE);
    let save = dir.0.join("save");
    fs::create_dir(&save).map_err(|_| "tempdir_unavailable")?;
    replace(&file, raw.as_bytes(), 0o600).map_err(|_| "tempfile_unavailable")?;
    let key = format!("{PACKAGE}.{name}.nfqws_opt");
    let uci = |op: &str, value: &str| {
        command(
            cli,
            &[
                "-c",
                &dir.0.to_string_lossy(),
                "-t",
                &save.to_string_lossy(),
                op,
                value,
            ],
        )
    };
    if !silent(&mut uci("set", &format!("{key}={opt}"))) || !silent(&mut uci("commit", PACKAGE)) {
        return Err("uci_failed");
    }
    let actual = capture(&mut uci("get", &key)).ok_or("uci_value_mismatch")?;
    let content = store::read_text(file).ok_or("uci_value_mismatch")?;
    Ok((content, actual))
}
fn candidate(
    raw: &str,
    name: &str,
    opt: &str,
) -> std::result::Result<(String, String), &'static str> {
    #[cfg(feature = "legacy-tests")]
    if let Ok(cli) = env::var("PROKOP_AUTOTUNE_UCI") {
        return injected_candidate(&cli, raw, name, opt);
    }
    const PACKAGE: &str = "prokop_autotune";
    let key = format!("{name}.nfqws_opt");
    let mut data = prokop_uci::Package::parse(PACKAGE, raw.as_bytes()).ok_or("uci_failed")?;
    if !data.set(&key, opt) {
        return Err("uci_failed");
    }
    let bytes = data.export().ok_or("uci_failed")?;
    drop(data);
    // Validate the serialized value that will be applied, including quoting.
    let actual = prokop_uci::Package::parse(PACKAGE, &bytes)
        .and_then(|mut p| p.get(&key))
        .and_then(|v| v.as_str().map(str::to_owned))
        .ok_or("uci_value_mismatch")?;
    Ok((String::from_utf8(bytes).map_err(|_| "uci_failed")?, actual))
}
pub(super) fn build(
    raw: &str,
    name: &str,
    opt: &str,
) -> std::result::Result<Candidate, &'static str> {
    if !safe_name(name) {
        return Err("mutation_not_exact");
    }
    let (content, actual) = candidate(raw, name, opt)?;
    if normalize(actual.trim()) != normalize(opt) {
        return Err("uci_value_mismatch");
    }
    let diff = snapshots::diff::changes(raw, &content);
    if !matches!(values(&diff),[d] if d["section"]==name&&d["option"]=="nfqws_opt") {
        return Err("mutation_not_exact");
    }
    let hash = hash(&content);
    if !valid_hash(&hash) {
        return Err("hash_unavailable");
    }
    Ok(Candidate { content, hash })
}
pub(super) fn validate_plan(p: &Value) -> bool {
    let c = &p["changes"][0];
    p["status"] == "ready"
        && p.items("changes").len() == 1
        && c.is_object()
        && p["owner"].is_object()
        && p["target"].is_object()
        && matches!(
            p["selection"]["confidence"].as_str(),
            Some("high" | "medium")
        )
        && p["selected"].is_string()
        && p["selected"] != "direct"
        && p["owner"]["section"].as_str().is_some_and(safe_name)
        && c["section"] == p["owner"]["section"]
        && c["option"] == "nfqws_opt"
        && c["from"].is_string()
        && c["to"].is_string()
        && valid_hash(&p.s("config_hash"))
        && valid_hash(&p.s("candidate_hash"))
}
pub(super) fn dns_status(dns: &Value) -> &'static str {
    if dns.on("fakeip") {
        "fakeip"
    } else if dns.number("answers", 0) > 0 {
        "real_address"
    } else {
        "no_answer"
    }
}
fn end(mut v: Value, state: &str, reason: &str) -> Value {
    v["status"] = state.into();
    v["reason"] = reason.into();
    v
}
fn fail(v: Value, reason: &str) -> Value {
    end(v, "failed", reason)
}
fn skip(v: Value, reason: &str) -> Value {
    end(v, "not_applicable", reason)
}
pub(super) fn watched<'a>(data: &'a Value, id: &str) -> Option<&'a Value> {
    data.items("targets")
        .iter()
        .find(|t| t["id"] == id && t.on("enabled") && t.number("watch_min_bps", 0) > 0)
}
impl Apply<'_> {
    pub(super) fn effective(&self, opt: &str) -> String {
        let value = normalize(opt);
        if value.is_empty() {
            normalize(&self.catalog.constants.s("ZAPRET_DEFAULT_NFQWS_OPT"))
        } else {
            value
        }
    }
    pub(super) fn owner(&self, sections: &[Value], host: &str, ip: &str, fakeip: bool) -> Value {
        let cfg = singbox(sections);
        let mut target = routing::Target::tls(host, ip);
        target.assume = true;
        target.fakeip = fakeip;
        let r = routing::Resolver::default().resolve(&cfg, sections, &target, &self.catalog);
        if r["status"] != "decided" {
            return json!({"decided":false,"reason":r["reason"],"rule":r["route_rule"]});
        }
        let mut owner = json!({"decided":true,"kind":r["route"],"rule":r["route_rule"],"outbound":r["outbound"]});
        if let Some(z) = r["zapret"].as_object() {
            owner["kind"] = "zapret".into();
            for (k, v) in z {
                owner[k] = v.clone();
            }
        }
        if !r["source_scope"].is_null() {
            owner["source_scoped"] = true.into();
        }
        owner
    }
    pub(super) fn plan(&self, sel: &Value, resolver: &str) -> Value {
        let mut v =
            json!({"status":"failed","reason":null,"target":null,"selected":null,"applied":false});
        let host = sel["target"].s("host");
        let ip = sel["target"].s("ip");
        let id = sel.s("selected");
        if sel["status"] != "selected"
            || !probe::valid_host(&host)
            || !probe::ipv4(&ip)
            || id.is_empty()
        {
            return fail(v, "invalid_selection");
        }
        let resolver = if resolver.is_empty() {
            sel["target"].s("resolver")
        } else {
            resolver.to_owned()
        };
        v["target"] =
            json!({"host":host,"ip":ip,"resolver":(!resolver.is_empty()).then_some(&resolver)});
        if !probe::ipv4(&resolver) {
            return fail(v, "resolver_missing");
        }
        v["selected"] = id.clone().into();
        v["selection"] = json!({"reason":sel["reason"],"confidence":sel["confidence"]});
        if !matches!(sel["confidence"].as_str(), Some("high" | "medium")) {
            return fail(v, "selection_confidence_too_low");
        }
        let Some(raw) = store::config() else {
            return fail(v, "config_unavailable");
        };
        v["config_hash"] = hash(&raw).into();
        if !valid_hash(&v.s("config_hash")) {
            return fail(v, "hash_unavailable");
        }
        let sections = routing::config::parse(&raw);
        if !sel.items("watch_ids").is_empty() {
            let data = policy::load(&sections);
            for key in sel.list("watch_ids") {
                let Some(t) = watched(&data, &key) else {
                    return fail(v, "watch_changed");
                };
                v["target"]["watch"][key] = watch::identity(t).into();
            }
        }
        let dns = probe::production_dns(&host);
        v["production_dns"] = dns_status(&dns).into();
        let owner = self.owner(&sections, &host, &ip, dns.on("fakeip"));
        v["owner"] = owner.clone();
        let entry = self.catalog.find(&id);
        v["selection"]["fingerprint"]=hash(&json_text(&json!({"host":host,"ip":ip,"selected":id,
            "reason":sel["reason"],"confidence":sel["confidence"],"nfqws_opt":entry.map(|e|&e["nfqws_opt"]),"probes":sel.items("probes").len()}))).into();
        let reason = if !dns.on("fakeip") {
            Some("target_not_fakeip_routed".into())
        } else if !owner.on("decided") {
            Some(format!("rule_owner_undecidable:{}", owner.s("reason")))
        } else {
            None
        };
        if id == "direct" {
            return if let Some(reason) = reason {
                skip(v, &reason)
            } else if owner["kind"] == "zapret" {
                end(
                    v,
                    "direct_not_applicable",
                    "direct_would_disable_dpi_for_rule",
                )
            } else {
                end(v, "no_change_required", "target_not_handled_by_dpi_rule")
            };
        }
        let Some(entry) = entry else {
            return fail(v, "unknown_candidate");
        };
        let checked = self.catalog.validate(entry);
        if checked["state"] != "supported" || checked["protocol"] != "tcp" {
            v["candidate_reason"] = checked["reason"].clone();
            return fail(v, "candidate_unsupported");
        }
        if checked["provider"] != "zapret" {
            return skip(v, "zapret2_apply_unsupported");
        }
        if let Some(reason) = reason {
            return skip(v, &reason);
        }
        if owner["kind"] != "zapret" {
            return skip(v, "target_not_handled_by_dpi_rule");
        }
        let name = owner.s("section");
        let Some(s) = section(&sections, &name) else {
            return skip(v, "target_not_handled_by_dpi_rule");
        };
        let current = normalize(&s["options"].s("nfqws_opt"));
        v["current_strategy"] = current.clone().into();
        v["scope"] = json!({"rule":name,"matchers":routing::config::scope(s)});
        let effective = self.effective(&current);
        let splice = strategy::splice(&effective, &checked.s("nfqws_opt"));
        if let Some(why) = splice["error"].as_str() {
            return skip(v, why);
        }
        v["proposed_strategy"] = splice["opt"].clone();
        v["profile"] =
            json!({"index":splice["profile"],"before":splice["before"],"after":splice["after"]});
        if splice["opt"] == effective {
            return end(v, "no_change_required", "candidate_already_active");
        }
        let candidate = match build(&raw, &name, &splice.s("opt")) {
            Ok(c) => c,
            Err(why) => return fail(v, why),
        };
        v["candidate_hash"] = candidate.hash.into();
        v["changes"] =
            json!([{"section":name,"option":"nfqws_opt","from":current,"to":splice["opt"]}]);
        v["status"] = "ready".into();
        v["created_at"] = at().into();
        v
    }
}
