//! Keep recovery events independent of the journal's retention and clear
//! operations. Only allowlisted fields may enter either store or the UI.
use super::*;
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    os::unix::fs::DirBuilderExt,
};
const HISTORY_MAX: usize = 65536;
fn path() -> PathBuf {
    env_or("PROKOP_HISTORY_FILE", "/etc/prokop/history.jsonl").into()
}
fn events_path() -> PathBuf {
    state_dir().join("health-events.json")
}
fn valid_id(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}
fn ids(value: &Value) -> Vec<&str> {
    values(value)
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| valid_id(s))
        .take(32)
        .collect()
}
fn notice(v: &Value) -> Option<Value> {
    let code = v["code"].as_str()?;
    let section = v["section"].as_str()?;
    if !(1..=64).contains(&section.len())
        || !section
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        return None;
    }
    let values = ids(&v["values"]);
    if values.is_empty() {
        return None;
    }
    let mut out = json!({"code":code,"section":section,"values":values,"replacements":ids(&v["replacements"])});
    match code {
        "update_interval_raised" => {
            for key in ["from", "to"] {
                let raw = v[key].as_str()?;
                if raw.len() > 16
                    || !raw.as_bytes().first().is_some_and(u8::is_ascii_digit)
                    || !raw
                        .bytes()
                        .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase() || c == b'.')
                {
                    return None;
                }
                out[key] = raw.into()
            }
        }
        "client_dns_intercept_off" => {
            let from = v["from"].as_str()?;
            if !matches!(from, "1" | "true" | "yes" | "on" | "auto") || v["to"] != "0" {
                return None;
            }
            out["from"] = from.into();
            out["to"] = "0".into()
        }
        "retired_rule_sets"
        | "subscription_options_removed"
        | "subscription_user_agent_in_effect" => (),
        _ => return None,
    }
    Some(out)
}
fn view(e: &Value) -> Option<Value> {
    let kind = e["kind"].as_str()?;
    let status = e["status"].as_str()?;
    let timestamp = e["timestamp"].as_i64()?;
    if !matches!(status, "success" | "failure" | "recovered" | "not_started") {
        return None;
    }
    let mut v = json!({"kind":kind,"status":status,"timestamp":timestamp});
    match kind {
        "autotune_apply" | "autotune_rollback" | "autotune_observation" => {
            if matches!(e["trigger"].as_str(), Some("manual" | "automatic")) {
                v["trigger"] = e["trigger"].clone()
            }
            if e["candidate"].as_str().is_some_and(valid_id) {
                v["candidate"] = e["candidate"].clone()
            }
        }
        "config_migration" => {
            let warnings = e
                .items("notices")
                .iter()
                .filter_map(notice)
                .take(16)
                .collect::<Vec<_>>();
            if !warnings.is_empty() {
                v["notices"] = Value::Array(warnings)
            }
        }
        "start"
        | "reload"
        | "restore"
        | "snapshot_create"
        | "snapshot_delete"
        | "snapshot_clear"
        | "autotune_mode"
        | "autotune_recommendation"
        | "autotune_run"
        | "cron_refresh"
        | "history_clear" => (),
        _ => return None,
    }
    Some(v)
}
pub(super) fn recent() -> Vec<Value> {
    let mut events = bounded_json(events_path(), 32768)
        .items("events")
        .iter()
        .filter_map(view)
        .rev()
        .take(10)
        .collect::<Vec<_>>();
    events.reverse();
    events
}
struct Journal {
    total: usize,
    events: VecDeque<Value>,
}
impl Journal {
    fn read(limit: usize) -> io::Result<Self> {
        let mut reader = BufReader::new(fs::File::open(path())?);
        let mut events = VecDeque::new();
        let mut total = 0;
        let mut line = Vec::new();
        loop {
            line.clear();
            let len = reader
                .by_ref()
                .take((HISTORY_MAX + 1) as u64)
                .read_until(b'\n', &mut line)?;
            if len == 0 {
                break;
            }
            if len > HISTORY_MAX {
                if line.last() != Some(&b'\n') {
                    reader.skip_until(b'\n')?;
                }
                continue;
            }
            let Some(event) = serde_json::from_slice(&line).ok().as_ref().and_then(view) else {
                continue;
            };
            total += 1;
            if events.len() == limit {
                events.pop_front();
            }
            events.push_back(event);
        }
        Ok(Self { total, events })
    }
    fn rotate(&self) -> io::Result<usize> {
        let mut used = 0;
        let mut lines = vec![];
        for v in self.events.iter().rev() {
            let line = format!("{}\n", json_text(v));
            used += line.len();
            if !lines.is_empty() && used > HISTORY_MAX * 3 / 4 {
                break;
            }
            lines.push(line);
        }
        lines.reverse();
        flush_as(&path(), lines.concat().as_bytes(), 0o600, true)?;
        Ok(self.total - lines.len())
    }
}
fn append(v: &Value, rotate: bool) -> io::Result<()> {
    let path = path();
    ensure_parent(&path)?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .read(true)
        .mode(0o600)
        .open(&path)?;
    let mut end = *b"\n";
    if file.metadata()?.len() != 0 {
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut end)?
    }
    // One O_APPEND write, including the separator after a torn line.
    let prefix = if end[0] == b'\n' { "" } else { "\n" };
    file.write_all(format!("{prefix}{}\n", json_text(v)).as_bytes())?;
    if rotate {
        let limit = retention::Limits::load().history;
        let history = Journal::read(limit)?;
        if history.total > limit + 10.max(limit / 4) || file.metadata()?.len() > HISTORY_MAX as u64
        {
            history.rotate()?;
        }
    }
    Ok(())
}
fn lock() -> io::Result<Option<fs::File>> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(state_dir())?;
    file_lock(
        &state_dir().join("history.lock"),
        number_env("PROKOP_HISTORY_LOCK_WAIT_MS", 5000),
    )
}
fn record(router: &Router, args: &[&str]) -> Result<u8> {
    let details: Value = serde_json::from_str(arg(args, 5)).unwrap_or_default();
    let Some(event) = view(
        &json!({"kind":arg(args,1),"status":arg(args,2),"timestamp":now().as_secs(),
        "trigger":arg(args,3),"candidate":arg(args,4),"notices":details["notices"]}),
    ) else {
        return Ok(1);
    };
    let lock = lock().ok().flatten();
    if append(&event, lock.is_some()).is_err() {
        log("warn", "cannot append Prokop history")
    }
    let mut events = recent();
    if events.len() == 10 {
        events.remove(0);
    }
    events.push(event.clone());
    let result = private_json(events_path(), &json!({"events":events}));
    drop(lock);
    let wanted = match event.s("kind").as_str() {
        "start" | "reload" | "autotune_observation" => event["status"] == "failure",
        "restore" => event["status"] == "failure" || event["status"] == "recovered",
        "autotune_rollback" => {
            event["status"] == "failure"
                || event["status"] == "success" && event["trigger"] == "automatic"
        }
        _ => false,
    };
    if wanted {
        let _ = notify::enqueue(router, "rollback", event);
    }
    result?;
    Ok(0)
}
fn modify(clear: bool, limit: usize) -> io::Result<usize> {
    let events = match Journal::read(limit) {
        Ok(v) => Some(v),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    if clear {
        let entry = json!({"kind":"history_clear","status":"success","timestamp":now().as_secs()});
        ensure_parent(&path())?;
        durable(path(), format!("{}\n", json_text(&entry)), 0o600)?;
        return Ok(events.map_or(0, |v| v.total));
    }
    events
        .filter(|v| v.total > limit)
        .map_or(Ok(0), |v| v.rotate())
}
pub(in crate::router) fn prune(clear: bool, limit: usize) -> Value {
    match lock() {
        Ok(Some(_held)) => match modify(clear, limit) {
            Ok(removed) => {
                json!({"status":if clear{"cleared"}else{"pruned"},"removed":removed})
            }
            Err(_) => json!({"status":"failed","reason":"write_failed"}),
        },
        lock => {
            json!({"status":if lock.is_err(){"failed"}else{"busy"},"reason":"history_lock_unavailable"})
        }
    }
}
pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let mode = arg(args, 0);
    if mode == "record" {
        return record(router, args);
    }
    let limits = retention::Limits::load();
    if mode == "history" {
        let journal = Journal::read(limits.history);
        let v = json!({"persistent":journal.is_ok(),"events":journal.map_or_else(|_|recent(),|v|v.events.into()),"retention":limits.view()});
        println!("{}", json_text(&v));
        return Ok(0);
    }
    let result = prune(mode == "clear", limits.history);
    println!("{}", json_text(&result));
    Ok(u8::from(!result["reason"].is_null()))
}
