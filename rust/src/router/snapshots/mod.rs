use super::*;
fn lock_path() -> PathBuf {
    env_or(
        "PROKOP_SNAPSHOT_LOCK_DIR",
        "/var/run/prokop/config-snapshot.lock",
    )
    .into()
}
fn active_entry(router: &Router, name: &str) -> bool {
    let Some((pid, ticks)) = name.strip_prefix("owner.").and_then(|s| s.split_once('.')) else {
        return false;
    };
    if !process::valid_pid(pid) || decimal(ticks).is_none() {
        return false;
    }
    let owner = process::Identity {
        pid: pid.into(),
        ticks: ticks.into(),
    };
    let source = router.modules().join("config/snapshots.uc");
    [
        "create",
        "delete",
        "restore",
        "apply",
        "confirm-working",
        "clear",
        "retention",
    ]
    .iter()
    .any(|op| {
        owner.module(
            router,
            "config/snapshots",
            &source.to_string_lossy(),
            op,
            false,
            false,
        )
    })
}
pub(super) fn busy(router: &Router) -> bool {
    fs::read_dir(lock_path()).is_ok_and(|mut entries| {
        entries.any(|e| e.is_ok_and(|v| active_entry(router, &v.file_name().to_string_lossy())))
    })
}

pub(super) fn fingerprint(text: &str) -> String {
    text.split('\n')
        .filter(|line| {
            let mut words = line.split([' ', '\t']).filter(|s| !s.is_empty());
            words.next() != Some("option") || words.next() != Some("shutdown_correctly")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) mod diff;
pub(super) mod protect;
mod schema;
pub(super) mod store;
mod transaction;
use retention::Limits;
use store::*;
fn failure(reason: &str) -> Value {
    json!({"status":"failed","reason":reason})
}
fn event(router: &Router, kind: &str, status: &str) {
    silent(&mut router.module("diagnostics/health", &["record", kind, status]));
}
fn retention(router: &Router, h: &str, s: &str) -> Value {
    let Some(limits) = Limits::parse(h, s) else {
        return json!({
            "status":"failed","reason":"invalid_input","history":{"min":20,"max":200,"default":50},"snapshots":{"min":6,"max":50,"default":20}
        });
    };
    if limits.save().is_err() {
        return failure("write_failed");
    }
    let journal = capture(&mut router.module("diagnostics/health", &["prune"]))
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_default();
    let mut result = json!({"status":"saved","history_limit":limits.history,"snapshot_limit":limits.snapshots,
        "removed_snapshots":prune(router),"removed_events":journal.number("removed",0)});
    if journal["status"] != "pruned" {
        result["history_pruned"] = false.into()
    }
    result
}
fn confirm(router: &Router, kind: &str, proof: &str) -> Value {
    let content = config();
    let refused = |reason: &str| json!({"status":"not_confirmed","reason":reason});
    if kind == "lifecycle" {
        let Ok(proof) = fs::read_to_string(proof) else {
            return refused("proof_unavailable");
        };
        if content.as_ref().is_some_and(|s| fingerprint(s) != proof) {
            return refused("config_changed");
        }
    }
    if kind != "autotune" {
        if let Some(reason) = content
            .as_deref()
            .and_then(|s| protect::objection(router, s))
        {
            return refused(reason);
        }
    }
    let keep = (kind == "autotune" && valid_id(proof)).then_some(proof);
    let item = create(
        router,
        LKG,
        Reuse::Always,
        keep.as_slice(),
        content.as_deref(),
    );
    let id = item["snapshot"].s("id");
    if !id.is_empty() && save(LKG, &id) {
        json!({"status":"confirmed"})
    } else {
        json!({"status":"failed"})
    }
}
fn edit(router: &Router, mode: &str, a: &str, b: &str, c: &str) -> Value {
    let unavailable = || failure("lock_unavailable");
    if matches!(mode, "clear" | "retention") && autotune::guard::held(router) {
        return json!({"status":"busy","reason":"autotune_in_progress"});
    }
    if cache::private_dir(&root()).is_err() {
        return unavailable();
    }
    let _owner = match lock::Owner::take(lock_path(), |name| active_entry(router, name)) {
        Ok(owner) => owner,
        Err(lock::Refusal::Busy) => {
            return json!({"status":"busy","reason":"snapshot_operation_in_progress"})
        }
        Err(_) => return unavailable(),
    };
    match mode {
        "create" => {
            let reason = match a {
                "" | "manual" => "manual",
                "automatic" => "before-reload",
                "before-apply" => "before-apply",
                _ => return failure("invalid_input"),
            };
            let answer = create(
                router,
                reason,
                if reason == "manual" {
                    Reuse::Never
                } else {
                    Reuse::Always
                },
                &[],
                None,
            );
            match reason {
                "manual" if answer["status"] == "created" => {
                    event(router, "snapshot_create", "success")
                }
                "before-apply" => {
                    if let Some(id) = answer["snapshot"]["id"].as_str() {
                        save(APPLY, id);
                    }
                }
                "before-reload" => remove_file(root().join(APPLY)),
                _ => (),
            }
            answer
        }
        "delete" => {
            if !valid_id(a) {
                return failure("invalid_input");
            }
            let Some(item) = snapshot(a, true) else {
                return failure("invalid_snapshot");
            };
            if let Some(reason) = protect::Protection::load(router).reason(&metadata(&item)) {
                return failure(reason);
            }
            if fs::remove_file(file(a)).is_err() {
                return failure("delete_failed");
            }
            event(router, "snapshot_delete", "success");
            json!({"status":"deleted"})
        }
        "restore" => {
            let answer = transaction::restore(router, a, b);
            if let Some(notices) = answer["notices"].as_array() {
                migration::report(router, notices)
            }
            if answer.on("started") && c != "autotune" {
                let result = match answer["status"].as_str() {
                    Some("success") => "success",
                    Some("recovered") => "recovered",
                    Some("restored_not_started") => "not_started",
                    _ => "failure",
                };
                event(router, "restore", result)
            }
            answer
        }
        "apply" => transaction::apply(router, a, b, c),
        "confirm-working" => confirm(router, a, b),
        "clear" => {
            let result = clear(router);
            if result.number("removed", 0) > 0 {
                event(
                    router,
                    "snapshot_clear",
                    if result["status"] == "cleared" {
                        "success"
                    } else {
                        "failure"
                    },
                )
            }
            result
        }
        "retention" => retention(router, a, b),
        _ => failure("invalid_input"),
    }
}
pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let (mode, a, b, c) = (arg(args, 0), arg(args, 1), arg(args, 2), arg(args, 3));
    let result = match mode {
        "list" => list(router),
        "diff" => diff::changes(
            &snapshot(a, true).ok_or_else(failed)?.s("content"),
            &config().ok_or_else(failed)?,
        ),
        "fixture-diff" => diff::changes(&read(a), &read(b)),
        "create" | "delete" | "restore" | "apply" | "confirm-working" | "clear" | "retention" => {
            edit(router, mode, a, b, c)
        }
        _ => return Ok(1),
    };
    println!("{}", json_text(&result));
    Ok(u8::from(matches!(
        result["status"].as_str(),
        Some("failed" | "needs_attention" | "busy" | "not_confirmed")
    )))
}
