//! Flash snapshots are immutable. Scanning reads each item once and
//! keeps only its metadata. All removal paths share one protection policy.
use super::*;
use retention::{Limits, RESERVED};
pub(in crate::router) const MAX: usize = 2 * 1024 * 1024;
pub(in crate::router) const LKG: &str = "last-known-working";
pub(super) const APPLY: &str = "apply-snapshot";
pub(in crate::router) fn root() -> PathBuf {
    env_or("PROKOP_SNAPSHOT_DIR", "/etc/prokop/config-snapshots").into()
}
pub(in crate::router) fn file(id: &str) -> PathBuf {
    root().join(format!("{id}.json"))
}
pub(in crate::router) fn read_text(path: impl AsRef<Path>) -> Option<String> {
    use std::io::Read;
    let mut file = fs::File::open(path).ok()?.take(MAX as u64 + 1);
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    (text.len() <= MAX).then_some(text)
}
pub(in crate::router) fn config() -> Option<String> {
    read_text(config_file())
}
pub(in crate::router) fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_-".contains(&c))
}
pub(in crate::router) fn valid_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
pub(in crate::router) fn hash(data: &str) -> String {
    // A pipe avoids writing a second copy of the complete secret-bearing
    // config to tmpfs for every comparison.
    let Ok(mut child) = Command::new("sha256sum")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return String::new();
    };
    let written = child
        .stdin
        .take()
        .is_some_and(|mut fd| fd.write_all(data.as_bytes()).is_ok());
    let Ok(result) = child.wait_with_output() else {
        return String::new();
    };
    if !written || !result.status.success() {
        return String::new();
    }
    String::from_utf8_lossy(&result.stdout)
        .split_whitespace()
        .next()
        .filter(|s| valid_hash(s))
        .unwrap_or_default()
        .to_string()
}
pub(in crate::router) fn snapshot(id: &str, verify: bool) -> Option<Value> {
    if !valid_id(id) {
        return None;
    }
    // A single control byte may become six bytes (\u00xx) in JSON.
    // Apply the actual UCI size limit to the decoded content below.
    let item = bounded_json(file(id), (MAX * 6 + 8192) as u64);
    let raw = item["content"].as_str()?;
    let digest = item["config_hash"].as_str()?;
    if item["id"] != id || raw.len() > MAX || !valid_hash(digest) || verify && hash(raw) != digest {
        return None;
    }
    Some(item)
}
fn valid_version(v: &str) -> bool {
    (1..=64).contains(&v.len())
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
pub(super) fn version_of(snapshot: &Value) -> String {
    ["prokop_version", compat::SNAPSHOT_VERSION]
        .iter()
        .map(|k| snapshot.s(k))
        .find(|s| valid_version(s))
        .unwrap_or_else(|| "unknown".into())
}
pub(super) fn current_version() -> String {
    let bin = prokop_bin();
    let version = if bin == "/usr/bin/prokop" {
        env_or("PROKOP_VERSION", env!("CARGO_PKG_VERSION"))
    } else {
        output(&bin, &["show_version"])
    };
    if valid_version(version.trim()) {
        version.trim().to_string()
    } else {
        "unknown".into()
    }
}
pub(super) fn metadata(item: &Value) -> Value {
    let clean = |key: &str, valid: &[&str]| {
        let v = item.s(key);
        if valid.contains(&v.as_str()) {
            v
        } else {
            "unknown".into()
        }
    };
    json!({
        "id":item["id"],"created_at":item.number("created_at",0),
        "kind":clean("kind",&["manual","automatic"]),
        "reason":clean("reason",&["manual","before-reload","before-apply","pre-restore","last-known-working","before-autotune","concurrent-change"]),
        "config_hash":item["config_hash"],"prokop_version":version_of(item)
    })
}
pub(in crate::router) fn pointer(name: &str) -> String {
    read(root().join(name)).trim().into()
}
pub(super) fn save(name: &str, id: &str) -> bool {
    let path = root().join(name);
    pointer(name) == id || atomic(&path, &format!("{id}\n")).is_ok()
}
pub(super) fn atomic(path: &Path, data: &str) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp.{}", stamp()));
    publish(path, Path::new(&tmp), data.as_bytes(), 0o600, true)
}
pub(super) fn lkg_hash() -> String {
    snapshot(&pointer(LKG), false).map_or_else(String::new, |v| v.s("config_hash"))
}
fn scan(with_schema: bool) -> Vec<Value> {
    let lkg = pointer(LKG);
    let mut rows = vec![];
    for entry in fs::read_dir(root()).into_iter().flatten().flatten() {
        if !entry.file_type().is_ok_and(|f| f.is_file()) {
            continue;
        }
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".json")) else {
            continue;
        };
        let Some(mut item) = snapshot(id, false) else {
            continue;
        };
        let mut entry = metadata(&item);
        entry["is_lkg"] = (lkg == id).into();
        if with_schema {
            entry["schema"] = if item["schema"]["config_version"].is_string()
                && item["schema"]["applied_migrations"].is_array()
            {
                item["schema"].take()
            } else {
                schema::metadata(item["content"].as_str().unwrap_or_default())
            }
        }
        rows.push(entry)
    }
    rows.sort_by_cached_key(|v| v.number("created_at", 0));
    rows
}
pub(super) fn list(router: &Router) -> Value {
    let mut rows = scan(true);
    let mut protect = protect::Protection::load(router);
    let live = schema::metadata(&config().unwrap_or_default());
    let mut version = None;
    for item in &mut rows {
        if let Some(reason) = protect.reason(item) {
            item["protected_reason"] = reason.into()
        }
        if schema::behind(&item["schema"], &live) {
            item["migration"] = json!({"from":item["prokop_version"],"to":version.get_or_insert_with(current_version)})
        }
        remove(item, "schema");
        remove(item, "config_hash")
    }
    Value::Array(rows)
}
fn manual_count(items: &[Value]) -> usize {
    items.iter().filter(|v| v["kind"] == "manual").count()
}
fn trim(
    router: &Router,
    items: &[Value],
    keep: &[&str],
    room: bool,
    automatic: bool,
) -> Option<usize> {
    let limit = Limits::load().snapshots.max(manual_count(items) + RESERVED);
    let needed = (items.len() + usize::from(room)).saturating_sub(limit);
    if needed == 0 {
        return Some(0);
    }
    let mut protection = protect::Protection::load(router);
    let mut removed = 0;
    for item in items {
        let id = item.s("id");
        if item["kind"] == "manual"
            || keep.contains(&id.as_str())
            || protection.reason(item).is_some()
        {
            continue;
        }
        if fs::remove_file(file(&id)).is_err() {
            break;
        }
        removed += 1;
        if removed == needed {
            return Some(removed);
        }
    }
    (automatic || !room).then_some(removed)
}
pub(super) fn prune(router: &Router) -> usize {
    trim(router, &scan(false), &[], false, true).unwrap_or_default()
}
pub(super) fn clear(router: &Router) -> Value {
    let mut protect = protect::Protection::load(router);
    let (mut removed, mut manual, mut kept, mut failed) = (0, 0, 0, false);
    for item in scan(false) {
        if item["kind"] == "manual" {
            manual += 1
        } else if protect.reason(&item).is_some() {
            kept += 1
        } else if fs::remove_file(file(&item.s("id"))).is_err() {
            failed = true
        } else {
            removed += 1
        }
    }
    let mut answer = json!({"status":if failed{"failed"}else{"cleared"},"removed":removed,"kept":kept,"manual":manual});
    if failed {
        answer["reason"] = "delete_failed".into()
    }
    answer
}
pub(super) enum Reuse {
    Always,
    Never,
    SameReason,
}
pub(super) fn create(
    router: &Router,
    reason: &str,
    reuse: Reuse,
    keep: &[&str],
    content: Option<&str>,
) -> Value {
    let current;
    let data = match content {
        Some(text) => text,
        None => {
            let Some(raw) = config() else {
                return failure("config_unavailable");
            };
            current = raw;
            &current
        }
    };
    if data.len() > MAX {
        return failure("config_unavailable");
    }
    let digest = hash(data);
    if digest.is_empty() {
        return failure("hash_unavailable");
    }
    let all = scan(false);
    if !matches!(reuse, Reuse::Never) {
        if let Some(item) = all.iter().find(|v| {
            v["config_hash"] == digest
                && (matches!(reuse, Reuse::Always) || v["reason"] == reason)
                && snapshot(&v.s("id"), false).is_some_and(|s| s["content"] == data)
        }) {
            return json!({"status":"existing","snapshot":item});
        }
    }
    let manual = reason == "manual";
    if manual {
        let count = manual_count(&all);
        let limit = Limits::load().snapshots - RESERVED;
        if count >= limit {
            return json!({"status":"failed","reason":"manual_limit_reached","limit":limit,"manual":count});
        }
    }
    let time = now();
    let id = format!("{}_{}", time.as_secs(), time.subsec_nanos());
    let item = json!({
        "id":id,"created_at":time.as_secs(),"kind":if manual{"manual"}else{"automatic"},"reason":reason,
        "config_hash":digest,"prokop_version":current_version(),"schema":schema::metadata(data),"content":data
    });
    let encoded = format!("{item}\n");
    if encoded.len() > MAX * 6 + 8192 || exists(file(&id)) {
        return failure("write_failed");
    }
    if trim(router, &all, keep, true, !manual).is_none() {
        return failure("retention_full");
    }
    if atomic(&file(&id), &encoded).is_err() {
        return failure("write_failed");
    }
    json!({"status":"created","snapshot":metadata(&item)})
}
pub(super) fn concurrent(router: &Router, keep: &[&str]) -> Value {
    create(router, "concurrent-change", Reuse::SameReason, keep, None)["snapshot"]["id"].clone()
}
