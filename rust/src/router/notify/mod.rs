//! Asynchronous delivery is independent of service transactions. Move a
//! batch into the durable outbox before acknowledging its input files.
use super::*;
mod checks;
pub(super) mod config;
mod messages;
mod send;
use self::config::Config;

const MARKER: &str = "# prokop-notify";
const STATE_MAX: u64 = 262144;
fn num(v: &Value) -> u64 {
    v.as_u64().or_else(|| decimal(&text(v))).unwrap_or_default()
}
fn directory() -> PathBuf {
    runtime_file("PROKOP_NOTIFY_DIR", "notify").into()
}
fn persisted() -> String {
    env_or("PROKOP_NOTIFY_PERSIST_FILE", "/etc/prokop/notify-sent.json")
}
fn prepare(dir: &Path) -> io::Result<()> {
    cache::private_dir(dir)?;
    cache::private_dir(&dir.join("queue"))
}
pub(super) fn enqueue(router: &Router, category: &str, mut event: Value) -> Result<bool> {
    if !Config::load(router)?.wants(category) {
        return Ok(false);
    }
    let dir = directory();
    prepare(&dir)?;
    let queue = dir.join("queue");
    if fs::read_dir(&queue)?.take(64).count() == 64 {
        return Ok(false);
    }
    event["category"] = category.into();
    event["time"] = now().as_secs().into();
    private_json(queue.join(format!("{}.json", stamp())), &event)?;
    if env_or("PROKOP_NOTIFY_NO_FLUSH", "") != "1" {
        spawn_background(&router.subcommand("notify/manager", &["flush"], router.installed()));
    }
    Ok(true)
}
fn subscription_keys(v: &Value) -> Value {
    let mut keys = json!({});
    if let Some(map) = v.as_object() {
        for (key, item) in map {
            if key.starts_with("subscription_") && item.is_array() {
                keys[key] = item.clone()
            }
        }
    }
    keys
}
fn persist(s: &Value) {
    let path = persisted();
    let keys = subscription_keys(&s["sent_keys"]);
    let saved = bounded_json(&path, 65536);
    if saved == keys || (saved.is_null() && keys == json!({})) {
        return;
    }
    if private_json(path, &keys).is_err() {
        log("warn", "subscription warnings may be repeated after reboot")
    }
}
fn load(dir: &Path) -> Value {
    let mut state = bounded_json(dir.join("state.json"), STATE_MAX);
    if !state.is_object() {
        state = json!({"sent_keys":subscription_keys(&bounded_json(persisted(),65536))})
    }
    for key in ["sent_keys", "nodes", "service", "last"] {
        if !state[key].is_object() {
            state[key] = json!({})
        }
    }
    for key in ["sent_times", "outbox"] {
        if !state[key].is_array() {
            state[key] = json!([])
        }
    }
    state["dropped"] = num(&state["dropped"]).into();
    state
}
fn save(dir: &Path, s: &Value) -> io::Result<()> {
    let data = format!("{}\n", json_text(s));
    if data.len() as u64 > STATE_MAX {
        return Err(io::Error::other("notification state too large"));
    }
    replace(&dir.join("state.json"), data.as_bytes(), 0o600)
}
fn pending(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "json")
}
fn schedule(mode: &str, c: &Config, s: &Value, dir: &Path) -> Value {
    let waiting = !s.items("outbox").is_empty()
        || fs::read_dir(dir.join("queue"))
            .is_ok_and(|mut entries| entries.any(|e| e.is_ok_and(|v| pending(&v.path()))));
    if c.active() && mode == "remove" && waiting {
        log(
            "warn",
            &format!(
                "{} undelivered messages wait for the next start of Prokop",
                s.items("outbox").len()
            ),
        );
    }
    let schedule = if !c.active() || mode == "remove" {
        None
    } else if stop_requested() {
        if mode == "flush" {
            return json!({"status":"ok","changed":false});
        }
        None
    } else if waiting {
        Some("* * * * *")
    } else if mode == "sync" || mode == "flush" && read(cron_line::file()).contains(MARKER) {
        Some("*/5 * * * *")
    } else {
        None
    };
    let line = schedule.map(|when| format!("{when} {} notify_tick >/dev/null 2>&1", prokop_bin()));
    let r = cron_line::rewrite(
        &env_or("PROKOP_NOTIFY_CRONTAB", "crontab"),
        MARKER,
        line.as_deref(),
    );
    if r["status"] == "failed" {
        log(
            "error",
            &format!("notification cron update failed: {}", r.s("reason")),
        )
    }
    json!({"status":r["status"],"reason":r["reason"],"enabled":r["enabled"]})
}
fn batch(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = vec![];
    for entry in fs::read_dir(dir.join("queue"))? {
        let entry = entry?;
        if pending(&entry.path()) {
            paths.push(entry.path())
        } else if entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|d| d.as_secs() > 60)
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    paths.sort_unstable();
    paths.truncate(64);
    Ok(paths)
}
fn flush(router: &Router, dir: &Path, tick: bool) -> Result<u8> {
    prepare(dir)?;
    let Some(_lock) = file_lock(&dir.join("lock"), if tick { 0 } else { 10000 })? else {
        return Ok(0);
    };
    let c = Config::load(router)?;
    let mut s = load(dir);
    let paths = batch(dir)?;
    if c.active() {
        let mut events = paths
            .iter()
            .map(|p| bounded_json(p, 8192))
            .filter(|e| e["kind"].is_string())
            .collect::<Vec<_>>();
        let t = now().as_secs();
        if tick {
            checks::tick(router, &c, &mut s, &mut events, t)?
        }
        messages::compose(router, &c, &mut s, &events, t);
    } else {
        s["outbox"] = json!([]);
        s["nodes"] = json!({});
        s["service"] = json!({});
    }
    save(dir, &s)?;
    for p in paths {
        let _ = fs::remove_file(p);
    }
    if c.active() {
        persist(&s);
        if !s.items("outbox").is_empty() {
            send::deliver(&c, &mut s);
            save(dir, &s)?
        }
    }
    schedule("flush", &c, &s, dir);
    Ok(0)
}
fn test(c: &Config, dir: &Path) -> Value {
    let fail = |reason: &str| json!({"status":"failed","reason":reason,"channels":[]});
    if !c.enabled {
        return fail("disabled");
    }
    if !c.active() {
        return fail("not_configured");
    }
    if prepare(dir).is_err() {
        return fail("local_error");
    }
    let lock = file_lock(&dir.join("lock"), 10000).ok().flatten();
    let mut s = load(dir);
    let result = send::test(c, &mut s);
    if lock.is_some() {
        let _ = save(dir, &s);
    }
    result
}
fn status(c: &Config, s: &Value) -> Value {
    let mut last = json!({});
    let channels = c.channels();
    for name in ["telegram", "webhook"] {
        let r = &s["last"][name];
        if r.is_object() {
            last[name] = json!({"time":num(&r["time"]),"status":r.s("status"),"reason":r["reason"],"route":r["route"]})
        }
    }
    let down = s["nodes"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| (v["down"] == true).then_some(k))
        .collect::<Vec<_>>();
    json!({"enabled":c.enabled,"active":c.active(),"channels":{"telegram":channels.contains(&"telegram"),"webhook":channels.contains(&"webhook")},
        "via_proxy":c.proxy.is_some(),"categories":c.categories,"pending":s.items("outbox").len(),"last":last,"nodes_down":down,"service_down":s["service"]["down"]==true})
}
pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let mode = arg(args, 0);
    let dir = directory();
    if mode == "fixture-text" {
        println!(
            "{}",
            messages::render(&serde_json::from_str(arg(args, 1)).unwrap_or_default())
                .unwrap_or_default()
        );
        return Ok(0);
    }
    if matches!(mode, "tick" | "flush") {
        return flush(router, &dir, mode == "tick");
    }
    let c = Config::load(router)?;
    let answer = match mode {
        "test" => test(&c, &dir),
        "status" => status(&c, &load(&dir)),
        "cron-sync" | "cron-hold" | "cron-remove" => schedule(&mode[5..], &c, &load(&dir), &dir),
        _ => return Err(invalid("unknown notification action")),
    };
    println!("{}", json_text(&answer));
    Ok(u8::from(mode != "status" && answer["status"] != "ok"))
}
