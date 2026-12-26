//! Temporary checks run through the per-section probe selector. A lease
//! never changes the user's active selector. Only its inbound is drained.
use super::*;
use std::{
    collections::BTreeMap,
    io::Read,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    time::Duration,
};

struct Probe {
    section: String,
    tag: String,
    inbound: String,
    proxy: String,
}
type Check<T> = std::result::Result<T, &'static str>;
fn valid(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}
fn probes() -> BTreeMap<String, Probe> {
    let host = env_or("SB_SERVICE_MIXED_INBOUND_ADDRESS", "127.0.0.1");
    section_caches()
        .filter_map(|cache| {
            let p = &cache["nodeProbe"];
            let section = p.s("section");
            let port = p.number("port", 0);
            let tag = p.s("tag");
            if !valid(&section) || !(1..=65535).contains(&port) || tag.is_empty() {
                return None;
            }
            Some((
                section.clone(),
                Probe {
                    section,
                    tag,
                    inbound: p.s("inbound"),
                    proxy: format!("http://{host}:{port}"),
                },
            ))
        })
        .collect()
}
fn proxies(router: &Router) -> Option<Value> {
    let mut data = clash(router, &["get_proxies"])?;
    data["proxies"].is_object().then(|| data["proxies"].take())
}
fn resolve(router: &Router, section: &str, node: &str) -> Check<Probe> {
    if !valid(section) || node.is_empty() {
        return Err("invalid_input");
    }
    let probe = probes().remove(section).ok_or("node_probe_not_enabled")?;
    let proxies = proxies(router).ok_or("clash_api_unavailable")?;
    let pool = probe.pool(&proxies).ok_or("probe_not_running")?;
    if !pool.iter().any(|tag| tag == node) {
        return Err("node_not_in_pool");
    }
    Ok(probe)
}
fn root() -> PathBuf {
    runtime_file("PROKOP_NODE_PROBE_LEASE_DIR", "node-probe").into()
}
fn read_lease(section: &str) -> Value {
    read_json(root().join(section).join("lease.json"))
}
fn token() -> Check<String> {
    let mut bytes = [0; 8];
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|_| "lease_unavailable")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
fn leased<T>(section: &str, op: impl FnOnce(&Path) -> Check<T>) -> Check<T> {
    let base = root();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&base)
        .map_err(|_| "lease_unavailable")?;
    let dir = base.join(section);
    let lock = base.join(format!(".{section}.lock"));
    let owner = my_pid();
    if !lock::acquire(&lock, &owner) {
        return Err("busy");
    }
    let result = op(&dir);
    lock::release(lock, &owner);
    result
}
fn stale(dir: &Path, lease: &Value) -> bool {
    if lease.is_object() {
        return lease.number("expires", 0) <= uptime() as i64;
    }
    fs::metadata(dir).map_or(true, |meta| {
        (now().as_secs() as i64).saturating_sub(meta.mtime()) > 30
    })
}
fn drop_dir(dir: &Path) -> bool {
    if dir.is_symlink() {
        return false;
    }
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        remove_file(entry.path())
    }
    fs::remove_dir(dir).is_ok()
}
impl Probe {
    fn pool(&self, proxies: &Value) -> Option<Vec<String>> {
        let p = &proxies[&self.tag];
        if !p.s("type").eq_ignore_ascii_case("selector") || !p["all"].is_array() {
            return None;
        }
        Some(
            strings(&p["all"])
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect(),
        )
    }
    fn point(&self, router: &Router, node: &str) -> bool {
        clash(router, &["set_group_proxy", &self.tag, node, "auto"]).is_some()
            && proxies(router).is_some_and(|data| data[&self.tag]["now"] == node)
    }
    fn acquire(&self, node: &str, seconds: u64) -> Check<String> {
        let id = token()?;
        leased(&self.section, |dir| {
            let create = || fs::DirBuilder::new().mode(0o700).create(dir);
            if create().is_err()
                && (!stale(dir, &read_lease(&self.section)) || !drop_dir(dir) || create().is_err())
            {
                return Err("busy");
            }
            let lease = json!({"id":id,"section":self.section,"node":node,"tag":self.tag,"expires":uptime()+seconds});
            if private_json(dir.join("lease.json"), &lease).is_err() {
                drop_dir(dir);
                return Err("lease_unavailable");
            }
            Ok(id)
        })
    }
    fn close(&self, router: &Router) {
        let Some(data) = clash(router, &["get_connections"]) else {
            return;
        };
        let suffix = format!("/{}", self.inbound);
        for item in data.items("connections") {
            if item.s("id").is_empty() {
                continue;
            }
            if item.items("chains").iter().any(|tag| *tag == self.tag)
                || (!self.inbound.is_empty() && item["metadata"].s("type").ends_with(&suffix))
            {
                clash(router, &["close_connection", &item.s("id")]);
            }
        }
    }
    fn release(&self, router: &Router, id: &str) -> &'static str {
        leased(&self.section, |dir| {
            let lease = read_lease(&self.section);
            if !lease.is_object() {
                return Ok(if dir.exists() { "busy" } else { "none" });
            }
            if !id.is_empty() && lease["id"] != id {
                return Ok("other");
            }
            self.close(router);
            Ok(if drop_dir(dir) { "released" } else { "busy" })
        })
        .unwrap_or("busy")
    }
    fn check(
        &self,
        router: &Router,
        node: &str,
        seconds: u64,
        op: impl FnOnce() -> Value,
    ) -> Check<Value> {
        let id = self.acquire(node, seconds)?;
        let result = if self.point(router, node) {
            op()
        } else {
            json!({"status":"inconclusive","reason":"probe_not_switched"})
        };
        self.release(router, &id);
        Ok(result)
    }
}
/// One request through a chosen node, apart from the traffic of the rule.
pub(super) fn through(router: &Router, section: &str, node: &str, profile: &Value) -> Check<Value> {
    let target = resolve(router, section, node)?;
    let seconds = profile["max_time"].as_u64().unwrap_or(20) + 10;
    target.check(router, node, seconds, || {
        probe::request(&target.proxy, profile)
    })
}
fn single(router: &Router, section: &str, node: &str, args: &[&str]) -> Check<Value> {
    let url = field_or(args, 3, probe::DEFAULT_URL).trim();
    let expect = field_or(args, 4, "2xx").trim().to_ascii_lowercase();
    let min = probe::bounded(arg(args, 5), 0, 0, 1 << 30).ok_or("invalid_input")?;
    let max = probe::bounded(arg(args, 6), 20, 1, 300).ok_or("invalid_input")?;
    if !probe::valid_url(url) || !probe::valid_expect(&expect) {
        return Err("invalid_input");
    }
    let profile = json!({"url":url,"expect":expect,"min_bytes":min,"max_time":max});
    let mut verdict = through(router, section, node, &profile)?;
    verdict["section"] = section.into();
    verdict["node"] = node.into();
    verdict["url"] = url.into();
    verdict["expect"] = expect.into();
    verdict["min_bytes"] = min.into();
    Ok(verdict)
}
fn multi(router: &Router, section: &str, node: &str) -> Check<Value> {
    let probe = resolve(router, section, node)?;
    let config = router
        .cursor()
        .map(|mut c| c.section(&uci::package(), section))
        .map_err(|_| "invalid_targets")?;
    let policy = config.opt("probe_policy", "all");
    let lines = match &config["probe_targets"] {
        Value::String(s) => s.split('\n').map(str::to_string).collect(),
        v => strings(v),
    };
    if !(1..=5).contains(&lines.len()) || !matches!(policy.as_str(), "any" | "all") {
        return Err("invalid_targets");
    }
    let mut targets = Vec::new();
    for line in &lines {
        let fields: Vec<_> = line.split_ascii_whitespace().collect();
        if line.len() > 1024 || fields.len() != 2 || !probe::valid_url(fields[0]) {
            return Err("invalid_targets");
        }
        let codes: Vec<_> = fields[1].split(',').collect();
        if !codes
            .iter()
            .all(|s| s.len() == 3 && decimal(s).is_some_and(|n| (100..600).contains(&n)))
        {
            return Err("invalid_targets");
        }
        targets.push((fields[0], codes))
    }
    let bytes = probe::bounded(&config.s("app_check_max_bytes"), 1 << 20, 1, 1 << 26)
        .ok_or("invalid_budget")?;
    let limit = bytes / targets.len() as u64;
    if limit == 0 {
        return Err("invalid_budget");
    }
    probe.check(router,node,30,||{
        let mut results=vec![];
        for (url,codes) in targets{
            let profile=json!({"url":url,"expect":codes[0],"min_bytes":0,"max_time":4,"stable":{"max_bytes":limit}});
            let mut v=probe::request(&probe.proxy,&profile);
            if v["reason"]=="http_status"&&codes.contains(&v.s("http_code").as_str()){
                v["status"]="success".into();v["reason"]="".into()
            }
            v["url"]=url.into();v["codes"]=json!(codes);results.push(v)
        }
        let (first,other)=if policy=="all"{("failure","success")}else{("success","failure")};
        let status=if results.iter().any(|r|r["status"]==first){first}
            else if results.iter().all(|r|r["status"]==other){other}else{"inconclusive"};
        json!({"results":results,"policy":policy,"status":status,"mode":"observe"})
    })
}

fn lease(router: &Router, section: &str, node: &str, seconds: &str) -> Check<Value> {
    let seconds = probe::bounded(seconds, 60, 1, 600).ok_or("invalid_input")?;
    let probe = resolve(router, section, node)?;
    let id = probe.acquire(node, seconds)?;
    if !probe.point(router, node) {
        probe.release(router, &id);
        return Err("probe_not_switched");
    }
    let watchdog = router.module(
        "singbox/node_probe",
        &["expire", section, &id, &seconds.to_string()],
    );
    if !spawn_background(&watchdog) {
        probe.release(router, &id);
        return Err("lease_unavailable");
    }
    log(
        "info",
        &format!("node probe: node {node} of rule {section} leased for {seconds} s"),
    );
    Ok(
        json!({"success":true,"section":section,"node":node,"proxy":probe.proxy,"lease":id,"expires_in":seconds}),
    )
}
fn release(router: &Router, section: &str, id: &str) -> Check<Value> {
    if !valid(section) {
        return Err("invalid_input");
    }
    let state = if let Some(probe) = probes().get(section) {
        probe.release(router, id)
    } else {
        leased(section, |dir| {
            let removed =
                dir.exists() && (id.is_empty() || read_lease(section)["id"] == id) && drop_dir(dir);
            Ok(if removed { "released" } else { "none" })
        })?
    };
    Ok(
        json!({"success":!matches!(state,"busy"|"other"),"released":state=="released","state":state}),
    )
}
fn list(router: &Router, section: &str) -> Value {
    let proxies = proxies(router);
    let mut rows = vec![];
    for (name, probe) in probes() {
        if !section.is_empty() && section != name {
            continue;
        }
        let lease = read_lease(&name);
        let left = lease.number("expires", 0).saturating_sub(uptime() as i64);
        let current = (left > 0).then(|| json!({"node":lease.s("node"),"expires_in":left}));
        rows.push(json!({"section":name,"proxy":probe.proxy,"nodes":proxies.as_ref().and_then(|p|probe.pool(p)),"lease":current}))
    }
    json!({"available":proxies.is_some(),"probes":rows})
}
pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let [op, a, b, c, d] = std::array::from_fn(|i| arg(args, i));
    let service = matches!(op, "lease" | "release");
    let result = match op {
        "check" => single(router, a, b, args),
        "multi" => multi(router, a, b),
        "lease" => lease(router, a, b, c),
        "release" => release(router, a, b),
        "list" => Ok(list(router, a)),
        "expire" => {
            require(valid(a) && !b.is_empty())?;
            std::thread::sleep(Duration::from_secs(decimal(c).unwrap_or_default().min(600)));
            if read_lease(a)["id"] == b
                && release(router, a, b).is_ok_and(|v| v["released"] == true)
            {
                log(
                    "warn",
                    &format!("node probe: lease of rule {a} ran out; its connections were closed"),
                )
            }
            return Ok(0);
        }
        "classify-fixture" => Ok(probe::classify(
            a.parse().unwrap_or_default(),
            b,
            field_or(args, 3, "2xx"),
            decimal(d).unwrap_or_default(),
        )),
        _ => {
            return Err(Failure(
                1,
                "Usage: singbox/node_probe <list|check|lease|release> ...".into(),
            ))
        }
    };
    let value = match result {
        Ok(value) => value,
        Err(reason) if service => json!({"success":false,"error":reason}),
        Err(reason) if op == "check" && reason != "invalid_input" => {
            json!({"status":"inconclusive","reason":reason,"section":a,"node":b})
        }
        Err(reason) => json!({"status":"inconclusive","reason":reason}),
    };
    println!("{}", json_text(&value));
    Ok(if service {
        u8::from(value["success"] != true)
    } else if matches!(op, "check" | "multi") {
        match value["status"].as_str() {
            Some("success") => 0,
            Some("failure") => 1,
            _ => 2,
        }
    } else {
        0
    })
}
