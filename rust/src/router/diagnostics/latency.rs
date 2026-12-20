//! Resume the same outbound generation after an interrupted update.
//! The reload lock covers a batch, not the retry delay or the handoff.
use super::*;
use std::time::Instant;
fn canonical(v: &mut Value) {
    match v {
        Value::Object(map) => {
            map.sort_keys();
            map.values_mut().for_each(canonical)
        }
        Value::Array(list) => list.iter_mut().for_each(canonical),
        _ => (),
    }
}
fn signature(path: &str) -> Option<String> {
    let mut config = read_json(path);
    let mut entries = config
        .get_mut("outbounds")?
        .as_array_mut()?
        .iter_mut()
        .filter(|v| clash::testable(v))
        .map(|v| {
            canonical(v);
            json_text(v)
        })
        .collect::<Vec<_>>();
    if entries.is_empty() {
        return None;
    }
    entries.sort_unstable();
    hash_data(&json_text(&json!(entries))).ok()
}
fn marker() -> String {
    env_or(
        "PROKOP_AUTOMATIC_LATENCY_PENDING_FILE",
        "/etc/prokop/automatic-latency-test.pending",
    )
}
fn load() -> Option<Value> {
    let data = bounded_json(marker(), 65536);
    let key = data.s("signature");
    (data.s("format") == "1"
        && key.len() == 32
        && key
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()))
    .then_some(data)
}
fn positive(key: &str, default: u64) -> u64 {
    decimal(&env_or(key, ""))
        .filter(|&n| n > 0)
        .unwrap_or(default)
}
fn complete(key: &str, success: bool) {
    let Some(mut data) = load().filter(|v| v["signature"] == key) else {
        return;
    };
    if success {
        remove_file(marker());
        return;
    }
    let attempts = data.number("failures", 0).max(0) as u64 + 1;
    let max = positive("PROKOP_AUTOMATIC_LATENCY_MAX_FAILURES", 5);
    let base = positive("PROKOP_AUTOMATIC_LATENCY_RETRY_BASE_SECONDS", 300);
    let delay = if attempts >= max {
        21600
    } else {
        base.saturating_mul(1u64 << (attempts - 1).min(63))
    };
    data["failures"] = attempts.into();
    data["retry_after"] = now().as_secs().saturating_add(delay).into();
    if private_json(marker(), &data).is_err() {
        log("warn", "Could not save the automatic latency retry pause")
    }
}
fn pending() -> String {
    env_or(
        "PROKOP_PENDING_RELOAD_FILE",
        "/var/run/prokop/reload.pending",
    )
}
struct Guard<'a> {
    router: &'a Router,
    path: String,
}
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        silent(&mut state(
            self.router,
            &["release-runtime-dir-lock", &self.path, &my_pid()],
        ));
    }
}
impl<'a> Guard<'a> {
    fn acquire(router: &'a Router, reload: bool) -> Option<Self> {
        let path = if reload {
            reload_dir()
        } else {
            runtime_file(
                "PROKOP_AUTOMATIC_LATENCY_TEST_LOCK_DIR",
                "automatic-latency-test.lock",
            )
        };
        let pid = my_pid();
        let mut cmd = if reload {
            state(
                router,
                &["acquire-runtime-dir-lock-wait", &path, &pid, "300"],
            )
        } else {
            state(router, &["acquire-runtime-dir-lock", &path, &pid])
        };
        silent(&mut cmd)
            .then_some(())
            .map(|_| Self { router, path })
    }
}
fn handoff(router: &Router) -> bool {
    silent(&mut state(
        router,
        &[
            "run-pending-reload-if-requested",
            &pending(),
            &service_init(),
        ],
    ))
}
fn ready(router: &Router) -> bool {
    silent(&mut state(router, &["single-ready-sing-box-runtime"]))
}
fn pid(router: &Router) -> String {
    capture(&mut state(router, &["sing-box-service-runtime-pid"]))
        .unwrap_or_default()
        .trim()
        .into()
}
fn proxies(client: &clash::Client) -> Option<Vec<String>> {
    let attempts = positive("PROKOP_AUTOMATIC_LATENCY_CLASH_READY_ATTEMPTS", 15);
    let started = Instant::now();
    for i in 1..=attempts {
        if let Ok(map) = client.proxies() {
            return Some(
                map.as_object()?
                    .iter()
                    .filter_map(|(k, v)| clash::testable(v).then_some(k.clone()))
                    .collect(),
            );
        }
        if started.elapsed().as_secs() >= attempts {
            break;
        }
        if i < attempts {
            pause()
        }
    }
    None
}
fn measure(router: &Router, mode: &str, key: &str, config: &str, job: Guard) -> u8 {
    let Some(mut reload) = Guard::acquire(router, true) else {
        log("warn","Automatic latency test deferred because Prokop did not finish reloading; the pending marker was retained");
        return 0;
    };
    let finish = |code: u8| {
        if exists(pending()) {
            handoff(router);
        }
        code
    };
    if !ready(router) {
        drop(job);
        drop(reload);
        log("info","Automatic latency test deferred because sing-box is not ready or multiple processes are running; the pending marker was retained");
        return finish(0);
    }
    let before = pid(router);
    let client = clash::Client::new(router).ok();
    let tags = client.as_ref().and_then(proxies);
    let reason = if tags.is_none() {
        "deferred because the Clash API is not ready"
    } else {
        "could not find the pending proxy set in the Clash API"
    };
    let (Some(client), Some(tags)) = (client, tags.filter(|v| !v.is_empty())) else {
        complete(key, false);
        drop(job);
        drop(reload);
        log("warn",&format!("Automatic latency test {reason}; the pending marker was retained with a retry pause"));
        return finish(1);
    };
    let verb = if mode == "resume" {
        "Resuming interrupted"
    } else {
        "Starting new"
    };
    log(
        "info",
        &format!(
            "{verb} automatic latency test for {} proxy outbounds",
            tags.len()
        ),
    );
    let batch = positive("PROKOP_AUTOMATIC_LATENCY_BATCH_SIZE", 4);
    let mut ok = true;
    for (i, tag) in tags.iter().enumerate() {
        ok &= client.measured(tag);
        if i + 1 == tags.len() || !(i as u64 + 1).is_multiple_of(batch) {
            continue;
        }
        drop(reload);
        if !handoff(router) || exists(pending()) {
            log(
                "info",
                "Automatic latency test yielded to a pending Prokop reload handoff",
            );
            return 0;
        }
        quiet(
            "sleep",
            &[&env_or("PROKOP_AUTOMATIC_LATENCY_BATCH_PAUSE", "1")],
        );
        let next = Guard::acquire(router, true);
        if next.is_none() || !ready(router) || before != pid(router) {
            let held = next.is_some();
            drop(next);
            drop(job);
            log("info","Automatic latency test was interrupted by reload; the pending marker was retained for the next start");
            return if held { finish(0) } else { 0 };
        }
        let Some(locked) = next else { return 0 };
        reload = locked;
    }
    // Check and acknowledge the marker while reloads are still serialized.
    let stale = signature(config).as_deref() != Some(key);
    if stale {
        log("info","Automatic latency test finished against a stale proxy generation; the pending marker was retained")
    } else {
        complete(key, ok);
        if ok {
            log(
                "info",
                "Automatic latency test completed successfully; the pending marker was removed",
            )
        } else {
            log("warn","Automatic latency test completed with errors; the pending marker was retained with a retry pause")
        }
    }
    drop(job);
    drop(reload);
    finish(u8::from(!stale && !ok))
}
pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    if arg(args, 0) == "proxy-outbounds-signature" {
        println!("{}", signature(arg(args, 1)).ok_or_else(failed)?);
        return Ok(0);
    }
    let Some(data) = load() else {
        if exists(marker()) {
            remove_file(marker());
            log(
                "warn",
                if exists(marker()) {
                    "Automatic latency test pending marker is invalid and could not be discarded; no test was started"
                } else {
                    "Discarded invalid automatic latency test pending marker; no test was started"
                },
            )
        }
        return Ok(0);
    };
    let key = data.s("signature");
    let path = router.settings()?.s("config_path");
    if signature(&path).as_deref() != Some(&key) {
        complete(&key, true);
        log("info","Discarded stale automatic latency test pending marker because the proxy set no longer matches");
        return Ok(0);
    }
    let Some(job) = Guard::acquire(router, false) else {
        log("info","Automatic latency test is already scheduled or running; coalescing the duplicate request");
        return Ok(0);
    };
    let delay = (data.number("retry_after", 0).max(0) as u64).saturating_sub(now().as_secs());
    if delay > 0 {
        log("info",&format!("Automatic latency test is deferred for {delay} seconds by its retry pause; it will continue automatically"));
        quiet("sleep", &[&delay.to_string()]);
        if !load().is_some_and(|m| m["signature"] == key)
            || signature(&path).as_deref() != Some(&key)
        {
            return Ok(0);
        }
    }
    Ok(measure(router, arg(args, 1), &key, &path, job))
}
