use super::*;
pub(super) fn dir() -> PathBuf {
    env_or("PROKOP_AUTOTUNE_STATE_DIR", "/var/run/prokop/autotune").into()
}
fn active(router: &Router, entry: &str, module: &str) -> Option<process::Identity> {
    let owner = lock::record_owner(entry)?;
    let args = process::argv(&owner.pid);
    let op = args.get(4)?;
    owner
        .module(router, module, op, false, false)
        .then_some(owner)
}
pub(super) fn live(router: &Router, entry: &str) -> bool {
    ["autotune/isolation", "autotune/apply"]
        .iter()
        .any(|m| active(router, entry, m).is_some())
}
pub(in crate::router) fn held(router: &Router) -> bool {
    fs::read_dir(dir().join("lock"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| live(router, &e.file_name().to_string_lossy()))
}

// Struct fields drop in declaration order. Remove the private directory
// only after releasing our record and only when it is empty.
pub(super) struct Lease {
    pub owner: lock::Owner,
    _root: EmptyRoot,
}
struct EmptyRoot;
impl Drop for EmptyRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir(dir());
    }
}
pub(super) fn acquire(router: &Router, join: bool) -> std::result::Result<Lease, lock::Refusal> {
    acquire_record(router, join).map(|owner| Lease {
        owner,
        _root: EmptyRoot,
    })
}
fn acquire_record(router: &Router, join: bool) -> std::result::Result<lock::Owner, lock::Refusal> {
    let path = dir().join("lock");
    let parent = env_or("PROKOP_AUTOTUNE_LOCK_OWNER", "");
    if join && !parent.is_empty() {
        return lock::Owner::join(path, &parent, || {
            active(router, &parent, "autotune/apply").is_some_and(|id| lock::ancestor(&id.pid))
        });
    }
    let root = dir();
    fs::create_dir_all(&root).map_err(|_| lock::Refusal::Unavailable)?;
    if !fs::symlink_metadata(&root).is_ok_and(|m| m.is_dir()) {
        return Err(lock::Refusal::Unavailable);
    }
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700))
        .map_err(|_| lock::Refusal::Unavailable)?;
    lock::Owner::take(path, |name| live(router, name))
}
pub(super) fn refusal(error: lock::Refusal) -> Value {
    match error {
        lock::Refusal::Unavailable => json!({"status":"failed","reason":"lock_unavailable"}),
        lock::Refusal::Busy => json!({"status":"busy","reason":"autotune_in_progress"}),
    }
}

#[cfg(feature = "test-fixtures")]
pub(in crate::router) fn test_acquire(router: &Router) -> bool {
    acquire(router, true).is_ok()
}

// Keep both real worker identities visible when the test kills the parent.
#[cfg(feature = "test-fixtures")]
pub(in crate::router) fn test_hold(router: &Router, module: &str, path: &Path) -> ExitCode {
    let joining = module == "autotune/isolation";
    let Ok(lease) = acquire(router, joining) else {
        println!("apply: no lock");
        return ExitCode::FAILURE;
    };
    if joining {
        if fs::write(path.join("joined"), std::process::id().to_string()).is_err() {
            return ExitCode::FAILURE;
        }
        for _ in 0..600 {
            if !path.is_dir() || path.join("release").exists() {
                return ExitCode::SUCCESS;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    } else if router
        .module(
            "autotune/isolation",
            &["hold-lock", path.to_str().unwrap_or_default()],
        )
        .env("PROKOP_AUTOTUNE_LOCK_OWNER", &lease.owner.name)
        .status()
        .is_ok_and(|s| s.success())
    {
        return ExitCode::SUCCESS;
    }
    ExitCode::FAILURE
}
