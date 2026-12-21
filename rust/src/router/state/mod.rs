//! Service predicates and the persistent reload snapshot. Each signature
//! must stay byte-compatible with snapshots from an earlier installation.
use super::*;
#[cfg(target_os = "linux")]
mod listeners;
mod runtime;
pub(super) use runtime::{
    core_processes, ports_ready, service as sing_box_pid, service_pid, standard_ports, ui_state,
};
pub(super) mod signature;

pub(super) fn poll<T>(op: &str, run: impl FnOnce(&[&str]) -> T) -> T {
    run(&[
        op,
        &env_or("RT_TABLE_NAME", "prokop"),
        &env_or("NFT_TABLE_NAME", "ProkopTable"),
        &env_or("NFT_FAKEIP_MARK", "0x04000000"),
        &env_or("PROKOP_RUNTIME_STABLE_MIN_AGE", "2"),
    ])
}
pub(super) fn running(router: &Router) -> bool {
    poll("prokop-stably-running", |args| {
        router.check("service/state", args)
    })
}

pub(super) const FIELDS: [&str; 14] = [
    "format",
    "service_trigger_signature",
    "dnsmasq_signature",
    "sing_box_signature",
    "nft_signature",
    "zapret_queue_signature",
    "zapret_runtime_signature",
    "zapret2_queue_signature",
    "zapret2_runtime_signature",
    "byedpi_runtime_signature",
    "list_signature",
    "cron_signature",
    "urltest_enabled_sections",
    "dont_touch_dhcp",
];

pub(super) fn value<'a>(data: &'a str, key: &str) -> Option<&'a str> {
    data.split('\n').find_map(|line| {
        let (name, value) = line.split_once('=').unwrap_or((line, line));
        (name == key).then_some(value)
    })
}
fn body(values: &Value) -> String {
    FIELDS
        .iter()
        .map(|k| format!("{k}={}\n", values.s(k)))
        .collect()
}
fn write(path: &str, data: impl AsRef<[u8]>) -> Result<()> {
    ensure_parent(Path::new(path))?;
    checked_file(path, data)?;
    Ok(())
}
fn pending_file() -> String {
    env_or(
        "PROKOP_PENDING_RELOAD_FILE",
        "/var/run/prokop/reload.pending",
    )
}
pub(super) fn mark_pending(path: &str, reason: &str) -> Result<()> {
    let now = now();
    let created = decimal(output("date", &["+%s"]).trim()).unwrap_or_default();
    let request = format!(
        "{}.{:}.{:09}",
        std::process::id(),
        now.as_secs(),
        now.subsec_nanos()
    );
    write(
        path,
        format!("reason={reason}\nupdated_at={created}\nrequest={request}\n"),
    )
}
fn consume(path: &str) -> bool {
    fs::remove_file(path).is_ok()
}
pub(super) fn handoff(path: &str, init: &str) -> Result<()> {
    if !consume(path) {
        return Ok(());
    }
    log("info", "Applying pending Prokop reload");
    if !silent(command(init, &["reload", "pending"]).stdin(Stdio::null())) {
        mark_pending(path, "pending_handoff_failed")?;
        log(
            "warn",
            "Pending Prokop reload handoff failed; request was retained",
        );
        return Err(failed());
    }
    Ok(())
}
fn cleanup_cache(path: &str) {
    remove_tree(path);
    for dir in children_with_prefix(Path::new("/tmp/prokop-rule-cache"), ".") {
        remove_tree(dir);
    }
}
fn cleanup_snapshots(path: &str) {
    if path.is_empty() {
        return;
    }
    for file in children_with_prefix(Path::new(path), ".snapshot.") {
        remove_file(file);
    }
}
fn save(router: &Router, path: &str, format: &str) -> Result<()> {
    write(path, body(&signature::snapshot(router, None, format)?))
}
fn captured(router: &Router, args: &[&str]) -> Result<()> {
    let target = arg(args, 1);
    let snapshot = arg(args, 2);
    let format = field_or(args, 3, "1");
    let clean = arg(args, 5) == "1";
    if snapshot.is_empty() {
        save(router, target, format)?;
        if clean {
            cleanup_cache(arg(args, 4));
            cleanup_snapshots(target);
        }
    } else {
        if !exists(snapshot) {
            save(router, snapshot, format)?;
        }
        write(target, fs::read(snapshot)?)?;
        if clean {
            cleanup_cache(arg(args, 4));
        }
        if arg(args, 6) == "1" {
            remove_file(snapshot);
        }
    }
    Ok(())
}

fn sync_time() {
    use std::{
        thread,
        time::{Duration, Instant},
    };
    if decimal(output("date", &["+%Y"]).trim()).is_none_or(|y| y >= 2024) {
        return;
    }
    let limit = decimal(&env_or("PROKOP_NTPD_QUERY_TIMEOUT_SECONDS", "15")).unwrap_or(15);
    let Ok(mut child) = command(
        &env_or("PROKOP_NTPD", "/usr/sbin/ntpd"),
        &[
            "-q",
            "-p",
            "194.190.168.1",
            "-p",
            "216.239.35.0",
            "-p",
            "216.239.35.4",
            "-p",
            "162.159.200.1",
            "-p",
            "162.159.200.123",
        ],
    )
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn() else {
        return;
    };
    let start = Instant::now();
    while start.elapsed().as_secs() < limit {
        if child.try_wait().is_ok_and(|s| s.is_some()) {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let mode = arg(args, 0);
    let path = arg(args, 1);
    let b = arg(args, 2);
    match mode {
        "file-first-line" => println!(
            "{}",
            fs::read_to_string(path)?
                .split('\n')
                .next()
                .unwrap_or_default()
        ),
        "get" | "has-key" => {
            let data = fs::read_to_string(path).map_err(|_| failed())?;
            let field = value(&data, b);
            if mode == "has-key" {
                require(field.is_some())?;
            } else if let Some(v) = field {
                println!("{v}");
            }
        }
        "time-sync-needed" => require(decimal(path).is_some_and(|y| y < 2024))?,
        "sync-time-if-needed" => sync_time(),
        "mark-pending-reload" => mark_pending(
            field_or(args, 1, &pending_file()),
            field_or(args, 2, "pending"),
        )?,
        "consume-pending-reload" => require(consume(field_or(args, 1, &pending_file())))?,
        "run-pending-reload-if-requested" => handoff(
            field_or(args, 1, &pending_file()),
            field_or(
                args,
                2,
                &env_or("PROKOP_SERVICE_INIT", "/etc/init.d/prokop"),
            ),
        )?,
        "acquire-runtime-dir-lock" => require(lock::acquire(path, b))?,
        "acquire-runtime-dir-lock-wait" => {
            require(lock::wait(path, b, decimal(arg(args, 3)).unwrap_or(300)))?
        }
        "release-runtime-dir-lock" => {
            lock::release(path, b);
        }
        "runtime-dir-lock-owner" => {
            let pid = lock::owner(path);
            require(!pid.is_empty())?;
            println!("{pid}");
        }
        "stop-requested" => require(stop_requested())?,
        "runtime-apply-allowed" => require(
            !stop_requested()
                && quiet(
                    "nft",
                    &[
                        "-t",
                        "list",
                        "table",
                        "inet",
                        field_or(args, 1, "ProkopTable"),
                    ],
                ),
        )?,
        "response-success" => require(input_json()["success"] == true)?,
        "stdin-first-field" => {
            if let Some(word) = input()
                .split('\n')
                .next()
                .and_then(|s| s.split_ascii_whitespace().next())
            {
                println!("{word}");
            }
        }
        "clear-reload-state" => {
            remove_file(path);
            remove_file(b);
            cleanup_snapshots(path);
        }
        "remove-file" => remove_file(path),
        "mark-reload-state-cron-unapplied" => {
            let raw = fs::read_to_string(path)?;
            let mut result = String::new();
            for line in raw
                .lines()
                .filter(|s| !s.is_empty() && !s.starts_with("cron_signature="))
            {
                result.push_str(line);
                result.push('\n');
            }
            result.push_str("cron_signature=unapplied\n");
            durable(path, result, 0o600)?;
        }
        "write-reload-state" => {
            let mut data = json!({});
            for (i, k) in FIELDS.iter().enumerate() {
                data[*k] = arg(args, i + 2).into();
            }
            write(path, body(&data))?;
        }
        "capture-reload-state"
        | "write-current-reload-state"
        | "write-current-reload-state-clean" => {
            save(router, path, field_or(args, 2, "1"))?;
            if mode.ends_with("-clean") {
                cleanup_cache(arg(args, 3));
                cleanup_snapshots(path);
            }
        }
        "write-captured-reload-state" => captured(router, args)?,
        "reload-state-text-fixture" => print!(
            "{}",
            body(&signature::snapshot(
                router,
                Some(path),
                field_or(args, 2, "1")
            )?)
        ),
        _ if signature::handles(mode) => return signature::action(router, args),
        _ => return runtime::action(router, args),
    }
    Ok(0)
}
