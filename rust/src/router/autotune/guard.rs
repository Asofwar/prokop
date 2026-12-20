use super::*;
pub(super) fn dir() -> PathBuf {
    env_or("PROKOP_AUTOTUNE_STATE_DIR", "/var/run/prokop/autotune").into()
}
fn active(router: &Router, entry: &str, module: &str) -> Option<process::Identity> {
    let owner = lock::record_owner(entry)?;
    let source = router.modules().join(format!("{module}.uc"));
    let args = process::argv(&owner.pid);
    // The mode follows either the ucode source path, or the library
    // directory in a direct invocation of the standalone worker.
    let op = args
        .iter()
        .position(|s| s.ends_with(&format!("/{module}.uc")))
        .and_then(|i| args.get(i + 1))
        .or_else(|| args.get(4))?;
    owner
        .module(router, module, &source.to_string_lossy(), op, false, false)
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
