use super::*;
use process::Identity;
const MODES: [&str; 4] = [
    "list-update",
    "list-update-if-due",
    "list-update-after-start",
    "prepare-list-cache",
];
fn pid() -> String {
    env_or(
        "PROKOP_LIST_UPDATE_PID_FILE",
        "/var/run/prokop_list_update.pid",
    )
}
fn result() -> String {
    runtime_file("PROKOP_LIST_UPDATE_RESULT_FILE", "list-update-result.json")
}
fn lock_dir() -> String {
    format!("{}.lock", pid())
}

fn check(router: &Router, id: &Identity, stop: bool) -> bool {
    let path = router.modules().join("components/updates.uc");
    let args = process::argv(&id.pid);
    let Some(mode) = args.last().filter(|item| MODES.contains(&item.as_str())) else {
        return false;
    };
    id.module(router, MODULE, &path.to_string_lossy(), mode, true, stop)
}
pub(in crate::router) fn running(router: &Router) -> bool {
    Identity::load(pid()).is_some_and(|id| {
        // Old list workers can omit the mode. This wider match is for
        // observing a busy update only. Never signal by prefix.
        let lib = router.modules();
        let source = lib.join("components/updates.uc");
        check(router, &id, false)
            || id.matches(
                "ucode",
                &[
                    "ucode",
                    "-L",
                    &lib.to_string_lossy(),
                    &source.to_string_lossy(),
                ],
                false,
                false,
            )
    })
}
pub(super) fn stop(router: &Router) {
    let file = pid();
    let owner = Identity::load(&file);
    let child = lock::owner(lock_dir());
    let mut stopped = false;
    if let Some(ticks) = process::ticks(&child) {
        let id = Identity {
            pid: child.clone(),
            ticks,
        };
        if check(router, &id, true) {
            stopped = true;
            lock::release(lock_dir(), &child);
        }
    }
    if let Some(id) = owner {
        if id.pid != child && check(router, &id, true) {
            stopped = true;
        }
        if Identity::load(&file).is_some_and(|old| old.pid == id.pid && old.ticks == id.ticks) {
            remove_file(file);
        }
    }
    if stopped {
        log("info", "Stopped list_update");
    }
    transfer::cleanup(if stopped { 2 } else { 0 });
}
pub(super) struct Claim {
    owner: Identity,
    pub failed_sources: Vec<String>,
    started: i64,
}
impl Claim {
    pub(super) fn begin(router: &Router) -> Result<Option<Self>> {
        let file = pid();
        ensure_parent(Path::new(&file))?;
        let lock = lock_dir();
        if running(router) || !lock::acquire(&lock, &my_pid()) {
            if running(router) || lock::busy(lock) {
                log("info", "Another lists update is already running, skipping");
                return Ok(None);
            }
            return Err(failed());
        }
        // The launcher PID remains the public identity through an upgrade.
        // The lock records the Rust child that owns the actual transaction.
        let owner =
            Identity::record(file, process::foreground_pid(router, MODULE)).inspect_err(|_| {
                lock::release(lock, &my_pid());
            })?;
        Ok(Some(Self {
            owner,
            failed_sources: vec![],
            started: seconds(),
        }))
    }
    pub(super) fn record(&self, ok: bool) {
        if private_json(result(),&json!({"started_at":self.started,"finished_at":seconds(),"success":ok,"failed_sources":self.failed_sources})).is_err(){
            log("warn","Could not record the lists update result");
        }
    }
}
impl Drop for Claim {
    fn drop(&mut self) {
        let file = pid();
        if Identity::load(&file)
            .is_some_and(|id| id.pid == self.owner.pid && id.ticks == self.owner.ticks)
        {
            remove_file(file);
        }
        lock::release(lock_dir(), &my_pid());
    }
}
pub(super) fn status(router: &Router) {
    let last = read_json(result());
    let result = if let Some(finished) = last["finished_at"].as_i64() {
        let failed: Vec<_> = last
            .items("failed_sources")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        json!({"started_at":last["started_at"].as_i64().unwrap_or_default(),"finished_at":finished,"success":last["success"]==true,"failed_sources":failed})
    } else {
        Value::Null
    };
    show(
        &json!({"running":running(router),"last_success_at":generation::last_success(),"last_result":result}),
    );
}
pub(super) fn launch(router: &Router) -> Result<()> {
    let busy = running(router);
    if !busy {
        let mut cmd = module(router, MODULE, &["list-update"]);
        cmd.envs(singbox::cache_env(router))
            .env("PROKOP_LIB", router.modules())
            .env("PROKOP_CONFIG_NAME", uci::package())
            .env("PROKOP_SERVICE_INIT", service_init());
        if !spawn_background(&cmd) {
            show(
                &json!({"success":false,"running":false,"started":false,"message":"Failed to start the lists update"}),
            );
            return Err(failed());
        }
    }
    show(&json!({"success":true,"running":true,"started":!busy}));
    Ok(())
}
