//! Persistent state holds summaries only. Keep full measurements, live
//! progress and delayed retries in RAM. Only a committed run writes flash.
use super::*;
use std::os::unix::fs::DirBuilderExt;
const KEEP: usize = 20;
fn path() -> PathBuf {
    env_or(
        "PROKOP_AUTOTUNE_STATE_FILE",
        "/etc/prokop/autotune/state.json",
    )
    .into()
}
fn last(id: &str) -> PathBuf {
    PathBuf::from(env_or(
        "PROKOP_AUTOTUNE_LAST_DIR",
        "/var/run/prokop/autotune/last",
    ))
    .join(format!("{id}.json"))
}
pub(super) fn valid(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}
pub(super) fn full(id: &str) -> Value {
    if valid(id) {
        read_json(last(id))
    } else {
        Value::Null
    }
}
pub(super) fn empty() -> Value {
    json!({"version":1,"targets":{},"groups":{},"applies":[],"next_run_at":null,"rotation":0,"worker":null,"recovered_at":null,"observation":null})
}
pub(super) fn load() -> Value {
    let path = path();
    let mut data = read_json(&path);
    let mut v = empty();
    if data["version"] != 1 {
        if path.is_file() {
            v["recovered_from"] = if data.is_object() {
                "unsupported_version"
            } else {
                "corrupt"
            }
            .into();
        }
        return v;
    }
    for k in ["targets", "groups"] {
        if let Some(items) = data[k].as_object_mut() {
            items.retain(|id, row| valid(id) && row.is_object());
            v[k] = data[k].take();
        }
    }
    if let Some(rows) = data["applies"].as_array_mut() {
        rows.retain(Value::is_object);
        v["applies"] = data["applies"].take();
    }
    for k in ["next_run_at", "recovered_at"] {
        if data[k].is_i64() {
            v[k] = data[k].take();
        }
    }
    if data["rotation"].is_u64() {
        v["rotation"] = data["rotation"].take();
    }
    if data["worker"].is_object() {
        v["worker"] = data["worker"].take();
    }
    let obs = &mut data["observation"];
    if valid(&obs.s("group")) && obs["apply_started_at"].is_i64() {
        v["observation"] = obs.take();
    }
    v
}
fn save(v: &mut Value) -> bool {
    let path = path();
    if fs::symlink_metadata(&path).is_ok_and(|m| !m.is_file()) {
        return false;
    }
    let recovering = !v["recovered_from"].is_null();
    if recovering {
        if v["recovered_at"].is_null() {
            v["recovered_at"] = at().into();
        }
        remove(v, "recovered_from");
    }
    keep(&mut v["applies"], KEEP);
    let text = format!("{}\n", json_text(v));
    if !recovering && fs::read_to_string(&path).is_ok_and(|s| s == text) {
        return true;
    }
    if let Some(parent) = path.parent() {
        if !parent.exists()
            && fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .is_err()
        {
            return false;
        }
    }
    if recovering {
        let mut backup = path.as_os_str().to_owned();
        backup.push(".corrupt");
        if let Ok(bytes) = fs::read(&path) {
            if replace(Path::new(&backup), &bytes, 0o600).is_err() {
                return false;
            }
        }
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp.{}", my_pid()));
    publish(&path, Path::new(&tmp), text.as_bytes(), 0o600, true).is_ok()
}
pub(super) fn update(change: impl FnOnce(&mut Value)) -> bool {
    let root = guard::dir();
    if cache::private_dir(&root).is_err() {
        return false;
    }
    let Ok(Some(_handle)) = file_lock(&root.join("state.lock"), u64::MAX) else {
        return false;
    };
    let mut state = load();
    change(&mut state);
    save(&mut state)
}
pub(super) fn keep(v: &mut Value, n: usize) {
    let list = array(v);
    if list.len() > n {
        list.drain(..list.len() - n);
    }
}
pub(super) fn recorded(mut v: Value, ok: bool) -> Value {
    if !ok {
        if v["status"] == "ok" {
            v["status"] = "failed".into();
            v["reason"] = "state_write_failed".into();
        }
        v["recorded"] = false.into();
    }
    v
}
pub(super) fn summarize(t: &Value, g: &Value, name: &str, r: &Value, begun: u64) -> Value {
    let id = t.s("id");
    if valid(&id) {
        let path = last(&id);
        if path.parent().is_some_and(|p| cache::private_dir(p).is_ok()) {
            let _ = private_json(path, r);
        }
    }
    let candidates:Vec<_>=r.items("candidates").iter().map(|c|{
        let ratio=c["success_ratio"].as_f64().map(|n|(1000.0*n).round()/1000.0);
        json!({"id":c["id"],"stability":c["stability"],"success":c["success"],"attempted":c["attempted"],
             "success_ratio":ratio,"median_tls_ms":c["median_tls_ms"],"failure_classes":c.items("failure_classes")})
    }).collect();
    let now = at();
    json!({"at":now,"status":r.opt("status","failed"),"reason":r["reason"],"selected":r["selected"],
       "confidence":r["confidence"],"leading":r["leading"],"ip":r["target"]["ip"],
       "block":r["block"]["type"].as_str().map(|s|json!({"type":s})),"provider":r["provider"],
       "tier":r["tier"].as_i64(),"large_object":r["large_object"].is_object(),"candidates":candidates,
       "host":t["host"],"group":name,"fingerprint":g["fingerprint"],"duration_s":now.saturating_sub(begun)})
}
pub(super) fn delayed(mut s: Value) -> Value {
    let mut delayed = read_json(guard::dir().join("postponed.json"));
    let w = &s["worker"];
    if delayed["worker"].is_object()
        && w["state"] != "running"
        && w.number("started_at", 0) <= delayed["worker"].number("started_at", 0)
    {
        s["worker"] = delayed["worker"].take();
        if delayed["next_run_at"].is_i64() {
            s["next_run_at"] = delayed["next_run_at"].take();
        }
    }
    s
}
pub(super) fn worker(mut w: Value) -> Value {
    if w["state"] != "running" {
        return w;
    }
    let dir = guard::dir();
    let run = read_json(dir.join("run-progress.json"));
    if run.is_object() && run["started_at"] == w["started_at"] {
        w["progress"] = run;
        let t = read_json(dir.join("tune-progress.json"));
        w["tune"] = if t.is_object() { t } else { Value::Null };
    }
    let active = fs::File::open(dir.join("worker.lock"))
        .is_ok_and(|f| matches!(f.try_lock(), Err(fs::TryLockError::WouldBlock)));
    if !active {
        w["state"] = "crashed".into();
    }
    w
}
