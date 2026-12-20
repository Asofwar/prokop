//! Named profiles reuse the snapshot store. Smart Detect creates a short
//! lived sing-box with only the selected outbound and its dependencies.
use super::*;
mod detect;
mod graph;
pub(super) use detect::smart;

type Reply = std::result::Result<Value, &'static str>;
pub(super) fn reply(result: Reply) -> Result<u8> {
    let mut answer = result.unwrap_or_else(|reason| json!({"success":false,"reason":reason}));
    if answer["status"]
        .as_str()
        .is_some_and(|v| !matches!(v, "created" | "success" | "restored_not_started"))
    {
        answer["success"] = false.into();
    }
    println!("{}", json_text(&answer));
    Ok(u8::from(answer["success"] == false))
}
fn snapshot(router: &Router, op: &str, arg: &str) -> Reply {
    router
        .subcommand("config/snapshots", &[op, arg], router.installed())
        .output()
        .ok()
        .and_then(|out| serde_json::from_slice(&out.stdout).ok())
        .ok_or("snapshot_operation_failed")
}
fn profile(router: &Router, mode: &str, name: &str) -> Reply {
    let dir = PathBuf::from(env_or("PROKOP_PROFILES_DIR", "/etc/prokop/profiles"));
    cache::private_dir(&dir).map_err(|_| "profile_storage_unavailable")?;
    let _lock = lock::Guard::try_acquire(dir.join("lock")).ok_or("profile_operation_busy")?;
    let index = dir.join("index.json");
    let mut data = if exists(&index) {
        read_json(&index)
    } else {
        json!({})
    };
    let entries = data.as_object_mut().ok_or("invalid_profile_index")?;
    if mode == "list" {
        let list: Vec<_> = entries
            .iter()
            .map(|(k, v)| json!({"name":k,"snapshot":v}))
            .collect();
        return Ok(json!({"success":true,"profiles":list}));
    }
    if !(1..=64).contains(&name.len()) || name.bytes().any(|b| b.is_ascii_control()) {
        return Err("invalid_profile_name");
    }
    let save = |data: &Value| durable(&index, format!("{}\n", json_text(data)), 0o600);
    if mode == "save" {
        if entries.contains_key(name) {
            return Err("profile_name_exists");
        }
        let result = snapshot(router, "create", "manual")?;
        let Some(id) = result["snapshot"]["id"]
            .as_str()
            .filter(|_| result["status"] == "created")
        else {
            return Ok(result);
        };
        entries.insert(name.into(), id.into());
        save(&data).map_err(|_| "profile_index_write_failed_snapshot_preserved")?;
        return Ok(json!({"success":true,"name":name,"snapshot":id}));
    }
    let id = entries
        .get(name)
        .and_then(Value::as_str)
        .ok_or("profile_not_found")?;
    match mode {
        "activate" => snapshot(router, "restore", id),
        "diff" => {
            let changes = snapshot(router, "diff", id)?;
            if changes.is_array() {
                Ok(json!({"success":true,"changes":changes}))
            } else {
                Ok(changes)
            }
        }
        "remove" => {
            entries.remove(name);
            save(&data).map_err(|_| "profile_index_write_failed")?;
            Ok(json!({"success":true}))
        }
        _ => Err("invalid_action"),
    }
}
pub(super) fn profiles(router: &Router, args: &[&str]) -> Result<u8> {
    reply(profile(router, arg(args, 0), arg(args, 1)))
}
