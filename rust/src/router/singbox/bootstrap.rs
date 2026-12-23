use super::super::process::Identity;
use super::*;
use std::{thread, time::Duration};
const PAUSE: Duration = Duration::from_millis(100);
fn dir() -> String {
    env_or(
        "PROKOP_LIST_BOOTSTRAP_DIR",
        &state_dir().join("list-bootstrap").to_string_lossy(),
    )
}

pub(super) fn stop() -> Result<()> {
    let dir = dir();
    let cfg = format!("{dir}/config.json");
    let args = ["sing-box", "run", "-c", &cfg, "-D", &dir];
    if let Some(process) = Identity::load(format!("{dir}/sing-box.pid")) {
        let running = || process.matches("sing-box", &args, true, true);
        for (signal, wait) in [("-15", 50), ("-9", 20)] {
            if !running() {
                break;
            }
            process.signal("sing-box", &args, true, signal);
            for _ in 0..wait {
                if !running() {
                    break;
                }
                thread::sleep(PAUSE);
            }
        }
        if running() {
            log(
                "error",
                &format!(
                    "The temporary sing-box for the list download (pid {}) did not stop",
                    process.pid
                ),
            );
            return Err(failed());
        }
    }
    require(remove_tree(&dir))
}
fn launch(
    router: &Router,
    settings: &Value,
    deferred: &str,
    stage: &str,
    label: &str,
) -> Result<()> {
    let root = dir();
    let cfg = format!("{root}/config.json");
    let path = format!("{root}/sing-box.log");
    let error = |message: &str, details: bool| {
        log("error", message);
        if details {
            log_lines(&read(&path), "error", "temporary sing-box: ");
        }
        let _ = stop();
        failed()
    };
    if fs::create_dir_all(&root)
        .and_then(|_| fs::set_permissions(&root, fs::Permissions::from_mode(0o700)))
        .is_err()
    {
        return Err(error(
            &format!("Cannot create {root} for the temporary sing-box"),
            false,
        ));
    }
    let opts = generator_args(
        router,
        settings,
        deferred,
        true,
        mwan_active(router, settings, true),
    );
    let status = redirected(
        router
            .module(
                "singbox/generator",
                &["generate-list-bootstrap-config", &cfg],
            )
            .args(opts)
            .arg(format!("{root}/generation"))
            .arg(stage),
        &path,
    )?;
    if status != 0 {
        return Err(error(
            &format!(
                "Cannot generate the temporary sing-box configuration: {}",
                reason(&path, status)
            ),
            false,
        ));
    }
    let (rc, message) = check(&cfg, &path)?;
    if rc != 0 {
        return Err(error(
            &format!("The temporary sing-box configuration is invalid: {message}"),
            false,
        ));
    }
    let out = fs::File::create(&path)?;
    let args = ["sing-box", "run", "-c", &cfg, "-D", &root];
    let mut child = command(args[0], &args[1..])
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out)
        .spawn()
        .map_err(|_| error("Cannot start the temporary sing-box", true))?;
    let Ok(id) = Identity::record(format!("{root}/sing-box.pid"), child.id()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error("Cannot record the temporary sing-box process", true));
    };
    let wait = env_or("PROKOP_LIST_BOOTSTRAP_START_WAIT", "300")
        .parse()
        .unwrap_or(300);
    for _ in 0..wait {
        if read(&path).contains("sing-box started") {
            log("info", &format!("Started a temporary sing-box {label}"));
            return Ok(());
        }
        if child.try_wait()?.is_some() || !id.matches("sing-box", &args, true, true) {
            break;
        }
        thread::sleep(PAUSE);
    }
    Err(error(
        &format!("The temporary sing-box {label} did not start"),
        true,
    ))
}
pub(super) fn start(router: &Router, deferred: Option<&str>) -> Result<()> {
    let settings = router.settings()?;
    let name = generator::download(&settings, "lists");
    if name.is_empty() {
        println!("{}", deferred.unwrap_or_default().trim());
        return Ok(());
    }
    stop()?;
    let mut deferred = match deferred {
        Some(s) => s.trim().to_owned(),
        None => prepare(router, true, true).inspect_err(|_| {
            log(
                "error",
                "Subscription caches are not ready for the temporary sing-box",
            )
        })?,
    };
    if deferred.split_ascii_whitespace().any(|word| word == name) {
        launch(
            router,
            &settings,
            &deferred,
            "subscriptions",
            &format!("to download the subscription of rule {name} the lists download through"),
        )?;
        let result = subscription(router, &["update-section-through-list-bootstrap", &name]);
        stop()?;
        let (status, text) = result?;
        log_lines(&text, "debug", "subscription cache: ");
        if !matches!(status, 0 | 2) {
            log("error",&format!("The subscription of rule {name} did not download through the rule it downloads through; the lists download through rule {name}, which has no nodes"));
            return Err(failed());
        }
        deferred = deferred
            .split_ascii_whitespace()
            .filter(|word| *word != name)
            .collect::<Vec<_>>()
            .join(" ");
    }
    launch(
        router,
        &settings,
        &deferred,
        "",
        &format!("to download the lists through rule {name}"),
    )?;
    println!("{deferred}");
    Ok(())
}
