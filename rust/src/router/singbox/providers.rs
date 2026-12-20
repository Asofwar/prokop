//! Extended core's provider files are hot-swappable only if removing the
//! nodes leaves the exact same runtime config, group order and defaults.
use super::*;
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;

fn directory() -> PathBuf {
    env_or(
        "PROKOP_SING_BOX_PROVIDER_DIR",
        &state_dir().join("sing-box-providers").to_string_lossy(),
    )
    .into()
}
fn path(rule: &str) -> PathBuf {
    directory().join(format!("{rule}.json"))
}
fn valid_rule(rule: &str) -> bool {
    !rule.is_empty() && rule.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}
fn group(v: &Value) -> bool {
    v["type"] == "selector" || v["type"] == "urltest"
}
fn quote(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if r"\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}
type Owners = HashMap<String, String>;
fn references(v: &Value, owners: &Owners, skip: &[&str]) -> bool {
    match v {
        Value::String(s) => owners.contains_key(s),
        Value::Array(a) => a.iter().any(|v| references(v, owners, &[])),
        Value::Object(o) => o
            .iter()
            .any(|(k, v)| !skip.contains(&k.as_str()) && references(v, owners, &[])),
        _ => false,
    }
}
fn convert(mut config: Value, wanted: &HashSet<String>) -> std::result::Result<Value, String> {
    if !config["outbounds"].is_array() {
        return Err("the configuration has no outbounds".into());
    }
    if !config["providers"].is_null() {
        return Err("the configuration has providers of its own".into());
    }
    let mut owner = Owners::new();
    let mut rules = Vec::new();
    let mut order = HashMap::<String, Vec<String>>::new();
    let mut kept = Vec::new();
    let mut nodes = HashMap::new();
    for out in std::mem::take(array(&mut config["outbounds"])) {
        let tag = out.s("tag");
        let (rule, short) = tag.split_once('/').unwrap_or(("", ""));
        if !valid_rule(rule) || !wanted.contains(rule) || group(&out) {
            kept.push(out);
            continue;
        }
        if matches!(out.s("type").as_str(), "direct" | "block" | "dns") {
            return Err(format!(
                "outbound '{tag}' is of a type a provider cannot hold"
            ));
        }
        if short.is_empty() {
            return Err(format!("outbound '{tag}' has no name within its rule"));
        }
        if !order.contains_key(rule) {
            rules.push(rule.to_owned());
        }
        order.entry(rule.into()).or_default().push(tag.clone());
        owner.insert(tag.clone(), rule.to_owned());
        nodes.insert(tag, out);
    }
    if rules.is_empty() {
        return Err("no subscription servers".into());
    }
    for out in &mut kept {
        let members = strings(&out["outbounds"]);
        let provided: Vec<_> = members.iter().filter(|m| owner.contains_key(*m)).collect();
        if provided.is_empty() {
            continue;
        }
        let tag = out.s("tag");
        if !group(out) {
            return Err(format!(
                "outbound '{tag}' lists servers and is no selector or urltest"
            ));
        }
        if ["providers", "include", "exclude", "use_all_providers"]
            .iter()
            .any(|&k| !out[k].is_null())
        {
            return Err(format!("group '{tag}' already selects by provider"));
        }
        let own: Vec<_> = members.iter().filter(|m| !owner.contains_key(*m)).collect();
        let mut selected = Vec::new();
        let mut picked = HashSet::new();
        for member in provided {
            let rule = &owner[member];
            if !selected.contains(&rule) {
                selected.push(rule);
            }
            picked.insert(member);
        }
        let mut core = own.clone();
        let mut alternatives = Vec::new();
        let mut every = true;
        for &rule in &selected {
            let tags = &order[rule];
            let relevant = tags.iter().filter(|m| picked.contains(*m));
            core.extend(relevant.clone());
            if tags.iter().all(|m| picked.contains(m)) {
                alternatives.push(format!("{}/.*", quote(rule)));
            } else {
                every = false;
                alternatives.extend(relevant.map(|s| quote(s)));
            }
        }
        if out["type"] == "urltest" && !core.iter().copied().eq(&members) {
            return Err(format!(
                "urltest group '{tag}' lists its servers in an order of its own"
            ));
        }
        let default = out.s("default");
        if owner.contains_key(&default) {
            if !own.is_empty() || core.first().copied() != Some(&default) {
                return Err(format!(
                    "selector '{tag}' defaults to a server that would not come first"
                ));
            }
            remove(out, "default");
        }
        out["outbounds"] = json!(own);
        out["providers"] = json!(selected);
        if !every {
            out["include"] = format!("^(?:{})$", alternatives.join("|")).into();
        }
    }
    for out in &kept {
        let skip: &[&str] = if group(out) {
            &["outbounds", "providers", "include"]
        } else {
            &[]
        };
        if references(out, &owner, skip) {
            return Err(format!(
                "outbound '{}' names a subscription server",
                out.s("tag")
            ));
        }
    }
    for (k, v) in config.as_object().into_iter().flatten() {
        if k != "outbounds" && references(v, &owner, &[]) {
            return Err(format!("'{k}' names a subscription server"));
        }
    }
    config["outbounds"] = kept.into();
    let mut providers = json!({});
    let mut entries = Vec::new();
    for rule in rules {
        let mut list = Vec::new();
        for tag in &order[&rule] {
            let mut server = nodes[tag].clone();
            server["tag"] = tag[rule.len() + 1..].into();
            if references(&server, &owner, &["tag"]) {
                return Err(format!("server '{tag}' names another subscription server"));
            }
            list.push(server);
        }
        providers[&rule] = list.into();
        entries.push(json!({"type":"local","tag":rule,"path":path(&rule)}));
    }
    config["providers"] = entries.into();
    Ok(json!({"converted":true,"config":config,"providers":providers}))
}

struct Derived {
    runtime: String,
    providers: Vec<(String, String)>,
    reason: String,
}

fn derive(router: &Router, raw: &str, version: &str) -> Result<Derived> {
    let original = |reason: String| Derived {
        runtime: raw.to_owned(),
        providers: vec![],
        reason,
    };
    if !generator::supports_providers(version) {
        return Ok(original(
            "sing-box-extended 2.7.3 or newer is required".into(),
        ));
    }
    let Ok(config) = serde_json::from_str::<Value>(raw) else {
        return Ok(original("the configuration is no JSON".into()));
    };
    let mut cursor = router.cursor()?;
    let mut wanted = HashSet::new();
    for out in config.items("outbounds") {
        let tag = out.s("tag");
        if let Some((rule, _)) = tag.split_once('/') {
            if valid_rule(rule)
                && !wanted.contains(rule)
                && cursor.ask(json!(["get_all", uci::package(), rule]))?[".type"] == "section"
            {
                wanted.insert(rule.to_owned());
            }
        }
    }
    let converted = match convert(config, &wanted) {
        Ok(data) => data,
        Err(reason) => return Ok(original(reason)),
    };
    let providers = converted["providers"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(rule, nodes)| (rule.clone(), json_text(&json!({"outbounds":nodes})) + "\n"))
        .collect();
    Ok(Derived {
        runtime: json_text(&converted["config"]) + "\n",
        providers,
        reason: String::new(),
    })
}

fn write_provider(rule: &str, data: &str) -> io::Result<()> {
    let dest = path(rule);
    let tmp = dest.with_file_name(format!(".{rule}.json.prokop-{}", std::process::id()));
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| {
        f.write_all(data.as_bytes())?;
        f.flush()?;
        if fs::read_to_string(&tmp)? != data {
            return Err(io::Error::other("short provider write"));
        }
        if let Ok(st) = fs::metadata(&dest) {
            std::os::unix::fs::chown(&tmp, Some(st.uid()), Some(st.gid()))?;
            f.set_permissions(fs::Permissions::from_mode(st.mode() & 0o7777))?;
        }
        fs::rename(&tmp, &dest)
    })();
    if result.is_err() {
        remove_file(tmp);
    }
    result
}

fn version(router: &Router, given: Option<&&str>) -> String {
    given.map_or_else(
        || {
            capture(
                router
                    .module("singbox/runtime", &["version"])
                    .stderr(Stdio::null()),
            )
            .unwrap_or_default()
            .trim()
            .into()
        },
        |v| (*v).to_owned(),
    )
}

fn prepare_runtime(router: &Router, config: &str, version: &str) -> Result<u8> {
    let raw = fs::read_to_string(config).map_err(|_| {
        log(
            "error",
            &format!("Cannot read {config} to derive the sing-box runtime configuration"),
        );
        failed()
    })?;
    let mut built = derive(router, &raw, version)?;
    let dir = directory();
    let runtime = runtime_config();
    let ready = fs::create_dir_all(&dir)
        .and_then(|()| fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)))
        .is_ok();
    let fallback = if !ready {
        log(
            "warn",
            &format!(
                "Cannot create {}; subscription servers stay in the sing-box configuration",
                dir.display()
            ),
        );
        Some("no provider directory")
    } else if let Some((rule, _)) = built
        .providers
        .iter()
        .find(|(r, body)| read(path(r)) != *body && write_provider(r, body).is_err())
    {
        log("warn",&format!("Cannot write the provider file of rule '{rule}'; subscription servers stay in the sing-box configuration"));
        Some("provider file")
    } else if !built.providers.is_empty() {
        let candidate = format!("{runtime}.candidate");
        let out = state_dir().join(format!("sing-box-runtime.check.{}", std::process::id()));
        let checked = if durable(&candidate, &built.runtime, 0o600).is_ok() {
            check(&candidate, &out.to_string_lossy()).unwrap_or_else(|e| (e.0, e.1))
        } else {
            (1, format!("cannot write {candidate}"))
        };
        remove_file(&candidate);
        remove_file(out);
        if checked.0 == 0 {
            None
        } else {
            log("warn",&format!("sing-box refused the configuration with subscription providers ({}); it runs {config} as it is",checked.1));
            Some("check")
        }
    } else {
        None
    };
    if let Some(reason) = fallback {
        built = Derived {
            runtime: raw,
            providers: vec![],
            reason: reason.into(),
        };
    }
    let mut names: Vec<_> = built
        .providers
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    names.sort_unstable();
    for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let file = entry.file_name();
        if let Some(name) = file.to_str().and_then(|s| s.strip_suffix(".json")) {
            if !name.starts_with('.') && !names.contains(&name) {
                remove_file(entry.path());
            }
        }
    }
    if fs::read_to_string(&runtime).as_ref().ok() != Some(&built.runtime)
        && durable(&runtime, &built.runtime, 0o600).is_err()
    {
        log(
            "error",
            &format!("Cannot write {runtime}; sing-box was not started"),
        );
        return Ok(1);
    }
    if names.is_empty() {
        log(
            "info",
            &format!("Subscription updates restart sing-box: {}", built.reason),
        );
    } else {
        log("info",&format!("sing-box reads the servers of rule(s) {} from providers: their subscription updates apply without a restart",names.join(", ")));
    }
    user::published(router, &runtime, true);
    Ok(0)
}

fn state(router: &Router, rule: &str) -> Option<Value> {
    let response = capture(
        router
            .module("diagnostics/runtime", &["clash-api", "get_provider", rule])
            .stderr(Stdio::null()),
    )?;
    let state: Value = serde_json::from_str(&response).ok()?;
    state["proxies"].is_array().then_some(state)
}

struct Update<'a> {
    rule: &'a str,
    contents: &'a str,
    previous: String,
    timestamp: Value,
    names: Vec<String>,
}
impl Update<'_> {
    fn verified(&self, router: &Router) -> bool {
        state(router, self.rule).is_some_and(|s| {
            s["updatedAt"] != self.timestamp
                && s.items("proxies")
                    .iter()
                    .map(|p| p.s("name"))
                    .eq(self.names.iter().cloned())
        })
    }
}

fn hot_apply(router: &Router, stage: &str, provided: Option<&&str>) -> Result<u8> {
    if router.cursor()?.get("sing-box.main.conffile")? != runtime_config() {
        log("info","sing-box does not run the derived configuration yet; the subscription update restarts it");
        return Ok(3);
    }
    let Ok(raw) = fs::read_to_string(stage) else {
        log(
            "info",
            "The subscription update restarts sing-box: the new configuration cannot be read",
        );
        return Ok(3);
    };
    let built = derive(router, &raw, &version(router, provided))?;
    if built.providers.is_empty() {
        log(
            "info",
            &format!(
                "The subscription update restarts sing-box: {}",
                built.reason
            ),
        );
        return Ok(3);
    }
    if read(runtime_config()) != built.runtime {
        log("info","The subscription update changes more than the servers of a provider; it restarts sing-box");
        return Ok(3);
    }
    // Preflight every provider before replacing the first one.
    let mut updates = Vec::new();
    for (rule, contents) in &built.providers {
        let Ok(previous) = fs::read_to_string(path(rule)) else {
            log("warn",&format!("The provider file of rule '{rule}' is missing; the subscription update restarts sing-box"));
            return Ok(3);
        };
        if previous == *contents {
            continue;
        }
        let Some(info) = state(router, rule) else {
            log("info",&format!("The Clash API does not list provider '{rule}'; the subscription update restarts sing-box"));
            return Ok(3);
        };
        let document: Value = serde_json::from_str(contents).map_err(|_| failed())?;
        let names = document
            .items("outbounds")
            .iter()
            .map(|p| format!("{rule}/{}", p.s("tag")))
            .collect();
        updates.push(Update {
            rule,
            contents,
            previous,
            timestamp: info["updatedAt"].clone(),
            names,
        });
    }
    let written = updates
        .iter()
        .take_while(|u| write_provider(u.rule, u.contents).is_ok())
        .count();
    let mut pending = updates.iter().collect::<Vec<_>>();
    if written == updates.len() {
        let limit = num(&env_or("PROKOP_PROVIDER_VERIFY_SECONDS", "5"))
            .unwrap_or(5)
            .max(1);
        for _ in 0..limit {
            if pending.is_empty() {
                break;
            }
            run("sleep", &["1"]);
            pending.retain(|u| !u.verified(router));
        }
    }
    if pending.is_empty() {
        let names = updates
            .iter()
            .map(|u| u.rule)
            .collect::<Vec<_>>()
            .join(", ");
        log("info",&format!("Subscription servers of rule(s) {names} were updated in the running sing-box without a restart"));
        return Ok(0);
    }
    let names = pending
        .iter()
        .map(|u| u.rule)
        .collect::<Vec<_>>()
        .join(", ");
    log("warn",&format!("sing-box did not take the new provider file(s) {names}; putting the previous ones back and restarting sing-box"));
    let mut result = 3;
    for u in &updates[..written] {
        if write_provider(u.rule, &u.previous).is_err() {
            result = 1;
        }
    }
    Ok(result)
}

pub(in crate::router) fn action(router: &Router, argv: &[&str]) -> Result<u8> {
    let mode = arg(argv, 0);
    let input = arg(argv, 1);
    if mode == "convert-fixture" {
        let wanted = arg(argv, 2).split(',').map(str::to_owned).collect();
        let value = convert(read_json(input), &wanted)
            .unwrap_or_else(|reason| json!({"converted":false,"reason":reason}));
        println!("{}", json_text(&value));
        return Ok(0);
    }
    let settings = router.settings()?;
    let enabled = hot_update(&settings);
    match mode {
        "prepare-runtime" if enabled => {
            let path = settings.s("config_path");
            let path = if path.is_empty() {
                "/etc/sing-box/config.json"
            } else {
                &path
            };
            prepare_runtime(
                router,
                field_or(argv, 1, path),
                &version(router, argv.get(2)),
            )
        }
        "prepare-runtime" => Ok(0),
        "hot-apply" if enabled => hot_apply(router, input, argv.get(2)),
        "hot-apply" => Ok(3),
        "conffile" => {
            println!(
                "{}",
                if enabled {
                    runtime_config()
                } else {
                    input.into()
                }
            );
            Ok(0)
        }
        "requested" => Ok(u8::from(!enabled)),
        _ => Err(invalid(format!("unknown mode: {mode}"))),
    }
}
