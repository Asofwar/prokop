//! Keep the DPI transition guard until a reload or a verified rollback
//! has completed. A queued reload does not prove what is running.
use super::*;
use protect::{guard, guarded};

fn busy(router: &Router) -> bool {
    lock::busy(reload_dir()) || list_running(router)
}
fn runtime_guard() -> bool {
    let table = env_or("NFT_TABLE_NAME", "ProkopTable");
    quiet(
        "nft",
        &["list", "table", "inet", &format!("{table}DpiGuard")],
    ) || quiet(
        "nft",
        &["list", "chain", "inet", &table, "prokop_transition_guard"],
    )
}
fn settled(router: &Router) -> bool {
    let limit = number_env("PROKOP_RUNTIME_GUARD_SETTLE_SECONDS", 30);
    let mut waited = 0;
    while runtime_guard() {
        if waited >= limit || !busy(router) {
            return true;
        }
        pause();
        waited += 1
    }
    false
}
fn pending() -> Option<(std::time::SystemTime, String)> {
    let path = env_or(
        "PROKOP_PENDING_RELOAD_FILE",
        "/var/run/prokop/reload.pending",
    );
    Some((fs::metadata(&path).ok()?.modified().ok()?, read(path)))
}
#[derive(PartialEq, Eq)]
enum Reload {
    Ran,
    Failed,
    Queued,
    Stopped,
    Invalid,
    Guarded,
}
fn reload(reason: &str) -> Reload {
    let before = pending();
    let program = env_or("PROKOP_RELOAD_COMMAND", "/etc/init.d/prokop");
    let Some(data) = capture(&mut command(&program, &["reload", reason])) else {
        return Reload::Failed;
    };
    for line in data.lines() {
        match line.trim() {
            "queued" => return Reload::Queued,
            "stopped" => return Reload::Stopped,
            _ => (),
        }
    }
    let now = pending();
    if now.is_some() && now != before {
        Reload::Queued
    } else {
        Reload::Ran
    }
}
fn attention(reason: &str) -> Value {
    json!({"status":"needs_attention","reason":reason,"guard":"active"})
}
fn release_failed() -> Value {
    attention("guard_release_failed")
}
#[derive(PartialEq, Eq)]
enum Swap {
    Done,
    Changed,
    Failed,
}

fn swap(expected: &str, data: &str, exact: bool) -> Swap {
    let path = PathBuf::from(config_file());
    let Some(base) = config() else {
        return Swap::Failed;
    };
    if base != expected && (exact || !schema::holds(expected)) {
        return Swap::Changed;
    }
    // Match the file libuci locks and compare again after writing the
    // candidate. Never clobber an edit committed during the flash flush.
    let Ok(fd) = fs::File::open(&path) else {
        return Swap::Failed;
    };
    if fd.try_lock().is_err() {
        return Swap::Changed;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", stamp()));
    let mut changed = false;
    if publish_checked(&path, Path::new(&tmp), data.as_bytes(), 0o600, true, || {
        if config().as_deref() != Some(base.as_str()) {
            changed = true;
            return Err(io::Error::other("configuration changed"));
        }
        Ok(())
    })
    .is_ok()
    {
        Swap::Done
    } else if changed {
        Swap::Changed
    } else {
        Swap::Failed
    }
}

struct Transition<'a> {
    router: &'a Router,
    before: &'a str,
    content: &'a str,
    pre: &'a Value,
    restore: Option<&'a Value>,
    migrated: bool,
    keep: &'a [&'a str],
}
impl Transition<'_> {
    fn reason(&self) -> &'static str {
        if self.restore.is_some() {
            "config-restore"
        } else {
            "autotune"
        }
    }
    fn finished(&self, stopped: bool) -> Value {
        if !guard(self.router, true) {
            return release_failed();
        }
        let changes = diff::changes(self.before, self.content);
        let Some(target) = self.restore else {
            return json!({"status":"success","changes":changes});
        };
        if stopped {
            return json!({"status":"restored_not_started","reason":"service_stopped","guard":"inactive","snapshot":metadata(target),"changes":changes});
        }
        let mut working = target.s("id");
        if self.migrated {
            working = create(
                self.router,
                "last-known-working",
                Reuse::Always,
                &[&working, &self.pre.s("id")],
                Some(self.content),
            )["snapshot"]
                .s("id");
        }
        if working.is_empty() || !save(LKG, &working) {
            return json!({"status":"needs_attention","reason":"lkg_update_failed","guard":"inactive"});
        }
        json!({"status":"success","snapshot":metadata(target),"changes":changes})
    }
    fn changed(&self, target: Reload, held: bool) -> Value {
        let id = self.pre.s("id");
        let mut keep = vec![id.as_str()];
        keep.extend_from_slice(self.keep);
        let saved = concurrent(self.router, &keep);
        let mut result = attention("config_changed_during_transaction");
        if target == Reload::Stopped || target == Reload::Ran && !held {
            if !guard(self.router, true) {
                result = release_failed()
            } else {
                result["guard"] = "inactive".into();
                if target == Reload::Stopped {
                    result["runtime"] = "stopped".into()
                }
            }
        }
        result["saved_snapshot"] = saved;
        result
    }
    fn rollback(&self, target: Reload, held: bool) -> Value {
        match swap(self.content, self.before, false) {
            Swap::Failed => return attention("config_rollback_failed"),
            Swap::Changed => return self.changed(target, held),
            Swap::Done => (),
        }
        let rollback = if held {
            Reload::Guarded
        } else {
            reload(self.reason())
        };
        if rollback == Reload::Guarded || rollback != Reload::Stopped && settled(self.router) {
            return attention("runtime_guard_active");
        }
        if rollback == Reload::Stopped {
            if !guard(self.router, true) {
                return release_failed();
            }
            return json!({"status":"failed","reason":if target==Reload::Invalid{"target_invalid"}else{"service_stopped"},"guard":"inactive","runtime":"stopped"});
        }
        if rollback != Reload::Ran {
            return attention(if rollback == Reload::Queued {
                "rollback_reload_queued"
            } else {
                "runtime_rollback_failed"
            });
        }
        if !guard(self.router, true) {
            return release_failed();
        }
        if self.pre["config_hash"] == lkg_hash() && !save(LKG, &self.pre.s("id")) {
            return json!({"status":"needs_attention","reason":"lkg_update_failed","guard":"inactive"});
        }
        json!({"status":"recovered","reason":if target==Reload::Queued{"target_reload_queued"}else{"target_reload_failed"},"guard":"inactive"})
    }
    fn run(&self) -> Value {
        let restore = self.restore.is_some();
        let inherited = restore && guarded(self.router);
        if !guard(self.router, false) {
            return failure("guard_unavailable");
        }
        let swapped = swap(self.before, self.content, true);
        if swapped != Swap::Done {
            let code = if swapped == Swap::Changed {
                "concurrent_change"
            } else {
                "replace_failed"
            };
            if inherited {
                return json!({"status":"failed","reason":code,"guard":"active"});
            }
            if guard(self.router, true) {
                return failure(code);
            }
            let mut result = if swapped == Swap::Changed {
                release_failed()
            } else {
                attention(code)
            };
            result["started"] = true.into();
            return result;
        }
        let valid = silent(
            &mut self
                .router
                .module("config/validator", &["validate-runtime"]),
        );
        let target = if valid {
            reload(self.reason())
        } else {
            Reload::Invalid
        };
        let held = target != Reload::Stopped && settled(self.router);
        let holds = schema::holds(self.content);
        // Autotune verifies the candidate against its own post-reload
        // fingerprint and owns the observation window after a live apply.
        let mut answer = if target == Reload::Ran && (holds || !restore) {
            if held {
                attention("runtime_guard_active")
            } else {
                self.finished(false)
            }
        } else if !holds {
            self.changed(target, held)
        } else if restore && target == Reload::Stopped {
            self.finished(true)
        } else {
            self.rollback(target, held)
        };
        answer["started"] = true.into();
        answer
    }
}
pub(super) fn restore(router: &Router, id: &str, expected: &str) -> Value {
    if !expected.is_empty() && !valid_hash(expected) {
        return failure("invalid_expected_hash");
    }
    let Some(target) = snapshot(id, true) else {
        return failure("invalid_snapshot");
    };
    let Some(before) = config() else {
        return failure("config_unavailable");
    };
    if !expected.is_empty() && hash(&before) != expected && hash(&fingerprint(&before)) != expected
    {
        return json!({"status":"needs_attention","reason":"config_changed_during_transaction","saved_snapshot":concurrent(router,&[id])});
    }
    let staged = PathBuf::from(env_or("PROKOP_UCI_SAVEDIR", "/tmp/.uci")).join(uci::package());
    if fs::metadata(staged).is_ok_and(|m| m.len() > 0) {
        return failure("uncommitted_uci_changes");
    }
    if busy(router) {
        return json!({"status":"busy","reason":"service_action_in_progress"});
    }
    if runtime_guard() {
        return if busy(router) {
            json!({"status":"busy","reason":"service_action_in_progress"})
        } else {
            failure("runtime_guard_active")
        };
    }
    let candidate = match schema::prepare(router, &target, &before) {
        Ok(c) => c,
        Err(reply) => return reply,
    };
    let pre = create(router, "pre-restore", Reuse::Never, &[id], Some(&before));
    if pre["status"] != "created" {
        return failure("pre_restore_snapshot_failed");
    }
    if config().as_deref() != Some(&before) {
        return failure("concurrent_change");
    }
    let migrated = !candidate.migration.is_null();
    let mut reply = Transition {
        router,
        before: &before,
        content: &candidate.content,
        pre: &pre["snapshot"],
        restore: Some(&target),
        migrated,
        keep: &[id],
    }
    .run();
    if migrated {
        reply["migration"] = candidate.migration;
        if !candidate.notices.is_empty() && reply.on("started") && schema::holds(&candidate.content)
        {
            reply["notices"] = Value::Array(candidate.notices);
        }
    }
    reply
}
pub(super) fn apply(router: &Router, candidate: &str, expected: &str, keep: &str) -> Value {
    let keep = valid_id(keep).then_some(keep);
    let Some(content) = read_text(candidate) else {
        return failure("candidate_unavailable");
    };
    let Some(before) = config() else {
        return failure("config_unavailable");
    };
    let stale = |reason: &str| json!({"status":"stale","reason":reason});
    if !valid_hash(expected) || hash(&before) != expected {
        return stale("config_changed");
    }
    if before == content {
        return json!({"status":"no_change","reason":"candidate_equals_config"});
    }
    if stop_requested() {
        return stale("service_stopped");
    }
    if busy(router) {
        return stale("service_action_in_progress");
    }
    if runtime_guard() {
        return stale(if busy(router) {
            "service_action_in_progress"
        } else {
            "runtime_guard_active"
        });
    }
    let pre = create(
        router,
        "before-autotune",
        Reuse::Never,
        keep.as_slice(),
        Some(&before),
    );
    if pre["status"] != "created" {
        return failure("pre_apply_snapshot_failed");
    }
    let mut reply = if config().as_deref() != Some(&before) {
        failure("concurrent_change")
    } else {
        Transition {
            router,
            before: &before,
            content: &content,
            pre: &pre["snapshot"],
            restore: None,
            migrated: false,
            keep: keep.as_slice(),
        }
        .run()
    };
    reply["pre_snapshot"] = pre["snapshot"]["id"].clone();
    reply
}
