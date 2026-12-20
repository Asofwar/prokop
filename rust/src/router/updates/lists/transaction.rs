//! Download without holding reload.lock. A complete candidate publishes
//! once, then a single list-content reload applies all pending changes.
use super::*;
use job::Claim;
fn proxy(settings: &Value) -> String {
    if !settings.on("download_lists_via_proxy")
        || settings.s("download_lists_via_proxy_section").is_empty()
    {
        return String::new();
    }
    format!(
        "{}:{}",
        env_or("SB_SERVICE_MIXED_INBOUND_ADDRESS", "127.0.0.1"),
        number_env("SB_SERVICE_MIXED_INBOUND_PORT", 4534)
    )
}
fn refresh_request() -> String {
    runtime_file(
        "PROKOP_RULESET_REFRESH_AFTER_LIST_FILE",
        "ruleset-refresh-after-list",
    )
}
fn refresh(router: &Router, request: &str, background: bool) -> bool {
    let action = match (request == "due", background) {
        (true, false) => "refresh-if-due",
        (false, false) => "refresh",
        (true, true) => "refresh-if-due-and-reload",
        (false, true) => "refresh-and-reload",
    };
    let mut cmd = optional_module(
        router,
        "PROKOP_RULESET_CACHE_UC",
        "singbox/ruleset_cache",
        &[action, &proxy(&router.settings().unwrap_or_default())],
    );
    if background {
        return spawn_background(&cmd);
    }
    let status = execute(cmd.stdout(Stdio::null()).stderr(Stdio::null()));
    if status > 1 {
        log(
            "warn",
            "Remote rule-set refresh failed; keeping its last-known-good cache",
        );
    }
    status == 0
}
fn deferred(router: &Router) {
    let file = refresh_request();
    let request = head(&file);
    remove_file(file);
    if !request.is_empty() {
        refresh(router, &request, true);
    }
}

pub(super) fn finish(
    router: &Router,
    claim: Option<Claim>,
    success: bool,
    applied: bool,
    changed: bool,
) -> Result<u8> {
    let marker = runtime_file("PROKOP_LIST_UPDATE_RELOAD_FILE", "list-update.reload");
    let pending = runtime_file("PROKOP_PENDING_RELOAD_FILE", "reload.pending");
    let status = u8::from(!success);
    let requested = exists(&marker);
    let file = refresh_request();
    let request = head(&file);
    if !applied {
        // Leave both deferred requests intact. The queued reload must be
        // drained even when we failed to acquire the reload lock.
        if requested {
            let _ = replace(Path::new(&marker), b"1\n", 0o600);
        }
        drop(claim);
        state(
            router,
            &["run-pending-reload-if-requested", &pending, &service_init()],
        );
        return Ok(status);
    }
    remove_file(file);
    let extra = !request.is_empty() && refresh(router, &request, false);
    drop(claim);
    let queued = fs::read(&pending).ok();
    if !changed && !extra && !requested && queued.is_none() {
        return Ok(status);
    }
    if replace(Path::new(&marker), b"apply-pending\n", 0o600).is_err() {
        log(
            "error",
            "Unable to persist the committed list generation's local runtime-apply request",
        );
        return Ok(1);
    }
    if queued.is_some() {
        state(router, &["consume-pending-reload", &pending]);
    }
    let result = detached(&service_init(), &["reload", "list-content"])
        .stdout(Stdio::piped())
        .output();
    let code = result
        .as_ref()
        .ok()
        .and_then(|v| v.status.code())
        .unwrap_or(1) as u8;
    if code != 0 {
        let _ = replace(Path::new(&marker), b"apply-failed\n", 0o600);
        if let Some(old) = queued {
            // A later writer's request is already sufficient for a reload.
            if !exists(&pending) {
                let _ = replace(Path::new(&pending), &old, 0o600);
            }
        }
        log("error","List generation was committed, but applying it to the runtime policy failed; retaining it for a local retry");
        return Ok(code);
    }
    if result.is_ok_and(|v| v.stdout.trim_ascii() == b"queued") {
        log("info","List generation was committed and its runtime apply was queued; retaining the local list-content request");
    }
    Ok(status)
}

struct Candidate(PathBuf);
impl Drop for Candidate {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}
impl Candidate {
    fn new() -> Result<Self> {
        let root = generation::rulesets();
        fs::create_dir_all(&root)?;
        let dir = output("mktemp", &["-d"]);
        let dir = dir.trim();
        require(!dir.is_empty())?;
        let work = Candidate(dir.into());
        let src = root.join(".");
        if !quiet("cp", &["-R", "-p", &src.to_string_lossy(), dir]) {
            log(
                "error",
                "Could not snapshot the active rule sets; aborting the list transaction",
            );
            return Err(failed());
        }
        Ok(work)
    }
}
fn reload_lock(router: &Router) -> Result<Held<'_>> {
    Held::acquire(router, &reload_dir(), Some(300)).ok_or_else(|| {
        log(
            "warn",
            "Lists update skipped because Prokop reload did not release the runtime lock",
        );
        failed()
    })
}
fn publish(router: &Router, claim: &mut Claim, prepare: bool) -> Result<bool> {
    let sig = signature(router)?;
    let data = snapshot(router, "")?;
    let proxy = proxy(&data["settings"]);
    if !proxy.is_empty() && !prepare {
        drop(reload_lock(router)?);
    }
    let mut remote = Remote::new(router)?;
    require(remote.probe(&proxy))?;
    log("info", "Downloading and processing lists");
    let downloads = remote.fetch(
        router,
        data.items("sections"),
        &proxy,
        prepare,
        &mut claim.failed_sources,
    )?;
    let _lock = if prepare {
        None
    } else {
        Some(reload_lock(router)?)
    };
    let candidate = Candidate::new()?;
    if env_or("PROKOP_LIST_GENERATION_FAIL_PHASE", "") == "nft-candidate-create" {
        log(
            "error",
            "Could not snapshot the active nftables table; aborting the list transaction",
        );
        return Err(failed());
    }
    let batch = Temp::new()?;
    import::rebuild(
        &data,
        &remote,
        &downloads.files,
        &candidate.0,
        Some(&batch.0),
    )?;
    let store = Store::open(sig.clone())?;
    if signature(router)? != sig {
        log(
            "warn",
            "List sources changed during the update; discarding the stale generation",
        );
        return Err(failed());
    }
    let (generation, changed) = store.commit(&candidate.0, &downloads.files)?;
    let time = now().as_secs();
    generation::mark_success(time, &sig);
    if store.persist(Some(&generation), time).is_ok() {
        log(
            "info",
            "Lists update completed successfully and was saved to persistent cache",
        );
    } else {
        log("warn","Lists update completed successfully in runtime memory; persistent cache was not changed");
    }
    Ok(changed)
}
fn update(router: &Router, prepare: bool) -> Result<u8> {
    log("info", "Starting lists update");
    transfer::cleanup(0);
    let Some(mut claim) = Claim::begin(router)? else {
        return Ok(0);
    };
    let result = publish(router, &mut claim, prepare);
    let ok = result.is_ok();
    if !ok {
        log("info", "Lists update failed");
    }
    claim.record(ok);
    if prepare {
        return Ok(u8::from(!ok));
    }
    finish(router, Some(claim), ok, ok, result.unwrap_or_default())
}
pub(super) fn run(router: &Router, mode: &str) -> Result<u8> {
    match mode {
        "list-update" | "prepare-list-cache" => {
            return update(router, mode == "prepare-list-cache")
        }
        "list-update-if-due" => {
            if paused() {
                return Ok(0);
            }
        }
        "list-update-after-start" => {
            transfer::cleanup(0);
            if !state(router, &["has-list-update-sources"]) {
                deferred(router);
                return Ok(0);
            }
            if signature(router)
                .and_then(Store::open)
                .and_then(|s| s.restore(false))
                .is_err()
            {
                log("info","Persistent list cache is missing, stale or invalid; scheduling a recovery update");
                return update(router, false);
            }
        }
        _ => return Err(failed()),
    }
    let interval = state::signature::update(&router.settings()?, false);
    let started = mode == "list-update-after-start";
    if interval.is_empty() {
        if started {
            deferred(router);
        }
        return Ok(u8::from(!started));
    }
    match due_at(
        Some(now().as_secs()),
        Some(generation::last_success()),
        cron::automatic(&interval),
    ) {
        Some(true) => update(router, false),
        Some(false) => {
            if started {
                deferred(router);
            }
            Ok(0)
        }
        None => {
            log(
                "error",
                &format!("Invalid update_interval value: {interval}"),
            );
            Ok(1)
        }
    }
}
