//! sing-box remains an independent program, supervised by procd. Generate
//! and check candidates off to the side before touching the running state.
mod bootstrap;
mod fingerprint;
pub(super) mod providers;
pub(super) mod service;
mod stage;
mod user;
use super::*;
use std::collections::BTreeMap;

pub(super) fn cache_env(router: &Router) -> BTreeMap<&'static str, String> {
    let state = state_dir();
    let temp = env_or("TMP_SING_BOX_FOLDER", "/tmp/sing-box");
    let persistent = env_or(
        "PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_DIR",
        "/etc/prokop/subscription-cache",
    );
    let mut vars = BTreeMap::from([
        ("PROKOP_CONFIG_NAME", uci::package()),
        (
            "PROKOP_LIB",
            router.modules().to_string_lossy().into_owned(),
        ),
        (
            "PROKOP_RUNTIME_STATE_DIR",
            state.to_string_lossy().into_owned(),
        ),
        (
            "TMP_RULESET_FOLDER",
            env_or("TMP_RULESET_FOLDER", &format!("{temp}/rulesets")),
        ),
        (
            "TMP_SUBSCRIPTION_FOLDER",
            env_or("TMP_SUBSCRIPTION_FOLDER", &format!("{temp}/subscriptions")),
        ),
        ("TMP_SING_BOX_FOLDER", temp),
        (
            "PROKOP_RUNTIME_CACHE_FORMAT",
            env_or("PROKOP_RUNTIME_CACHE_FORMAT", "11"),
        ),
        (
            "PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_FORMAT",
            env_or("PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_FORMAT", "10"),
        ),
        (
            "PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_FORMAT_FILE",
            env_or(
                "PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_FORMAT_FILE",
                &format!("{persistent}/cache-format"),
            ),
        ),
        ("PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_DIR", persistent),
        (
            "PROKOP_SERVICE_INIT",
            env_or("PROKOP_SERVICE_INIT", "/etc/init.d/prokop"),
        ),
    ]);
    for (key, name) in [
        (
            "PROKOP_SUBSCRIPTION_UPDATE_STATE_DIR",
            "subscription-update",
        ),
        ("PROKOP_SUBSCRIPTION_LINKS_DIR", "subscription-links"),
        ("PROKOP_SUBSCRIPTION_METADATA_DIR", "subscription-metadata"),
        ("PROKOP_OUTBOUND_METADATA_DIR", "outbound-metadata"),
        ("PROKOP_SECTION_CACHE_DIR", "section-cache"),
        ("PROKOP_RUNTIME_CACHE_FORMAT_FILE", "cache-format"),
        ("PROKOP_PENDING_RELOAD_FILE", "reload.pending"),
    ] {
        vars.insert(key, env_or(key, &state.join(name).to_string_lossy()));
    }
    vars
}
fn failure(phase: &str) -> bool {
    env_or("PROKOP_SINGBOX_CONFIG_FAIL_PHASE", "") == phase
}

fn reason(path: &str, code: u8) -> String {
    read(path)
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map_or_else(|| format!("exit status {code}"), str::to_owned)
}

pub(super) fn check(path: &str, out: &str) -> Result<(u8, String)> {
    let status = redirected(
        command("sing-box", &["-c", path, "check"])
            .env(
                "GOMEMLIMIT",
                env_or("PROKOP_SING_BOX_CHECK_GOMEMLIMIT", "32MiB"),
            )
            .env("GOGC", env_or("PROKOP_SING_BOX_CHECK_GOGC", "25")),
        out,
    )?;
    let mut message = if status == 0 {
        String::new()
    } else {
        read(out).trim().to_owned()
    };
    if status != 0 && message.is_empty() {
        message = format!("exit status {status}");
    }
    Ok((status, message))
}

fn subscription(router: &Router, args: &[&str]) -> Result<(u8, String)> {
    combined(
        router
            .module("subscription/cache", args)
            .envs(cache_env(router)),
    )
}

fn prepare(router: &Router, prepared: bool, no_refresh: bool) -> Result<String> {
    let (status, text) = subscription(
        router,
        &["prepare-caches", "runtime", bit(prepared), bit(no_refresh)],
    )?;
    if status != 0 {
        log(
            "fatal",
            "Subscription caches are not ready for sing-box config generation. Aborted.",
        );
        log_lines(&text, "debug", "subscription cache: ");
        return Err(failed());
    }
    Ok(text.trim().to_owned())
}

pub(super) fn populate(router: &Router, deferred: &str) -> bool {
    let names = [
        ("NFT_TABLE_NAME", "ProkopTable"),
        ("NFT_COMMON_SET_NAME", "prokop_subnets"),
        ("NFT_PORT_SET_NAME", "prokop_ports"),
        ("NFT_IP_PORT_SET_NAME", "prokop_ip_ports"),
        ("NFT_INTERFACE_SET_NAME", "prokop_interfaces"),
        ("NFT_LOCALV4_SET_NAME", "localv4"),
        ("NFT_FAKEIP_MARK", "0x04000000"),
        ("NFT_COMMON6_SET_NAME", "prokop_subnets6"),
        ("NFT_IP_PORT6_SET_NAME", "prokop_ip6_ports"),
        ("NFT_LOCALV6_SET_NAME", "localv6"),
    ];
    live(
        router
            .module(
                "nft/apply",
                &["nft-populate-runtime-sets-from-uci", "1", deferred],
            )
            .args(names.map(|(k, v)| env_or(k, v))),
    )
}

fn mwan_active(router: &Router, settings: &Value, quiet: bool) -> bool {
    let mwan = live(&mut router.module("config/validator", &["mwan3-is-active"]));
    if mwan && !quiet {
        let iface = settings.s("output_network_interface");
        if settings.on("enable_output_network_interface") && !iface.is_empty() {
            log("warn",&format!("mwan3 is active and Output Network Interface is set to '{iface}'; sing-box egress is pinned to this interface"));
        } else {
            log("warn","mwan3 is active; disabling sing-box auto_detect_interface so mwan3 can control egress routing");
        }
    }
    mwan
}
fn generator_args(
    router: &Router,
    settings: &Value,
    deferred: &str,
    quiet: bool,
    mwan: bool,
) -> [String; 5] {
    let binary = service::Binary::new(router);
    let version = binary.version();
    [
        service::listen(settings, quiet),
        bit(mwan).into(),
        bit(binary.extended(&version)).into(),
        deferred.trim().to_owned(),
        version,
    ]
}

struct Generation(Temp);
impl Drop for Generation {
    fn drop(&mut self) {
        remove_file(format!("{}.offline", self.0 .0));
        remove_tree(stage::cache(&self.0 .0));
    }
}

fn publish(router: &Router, source: &str, config: &str) -> Result<()> {
    stage::save(router, source, config)?;
    stage::publish_cache(source, "")
        .inspect_err(|_| log("error", "Failed to publish sing-box dashboard cache"))
}

fn initialize(router: &Router, staging: bool, args: &[&str]) -> Result<()> {
    let settings = router.settings()?;
    let config = settings.s("config_path");
    if config.is_empty() {
        return Err(fatal("sing-box config path is empty. Aborted."));
    }
    let populate_sets = yes(field_or(args, 0, bit(!staging)));
    let mwan = mwan_active(router, &settings, false);
    let mut deferred = arg(args, 3).trim().to_owned();
    if deferred.is_empty() {
        deferred = prepare(router, yes(arg(args, 1)), yes(arg(args, 2)))?;
    }
    let options = generator_args(router, &settings, &deferred, false, mwan);
    let (stage, checked) = if staging {
        (arg(args, 4), "")
    } else {
        ("", arg(args, 4))
    };
    let reusable = !stage.is_empty() && arg(args, 5) == "reusable" && !populate_sets;
    let inputs = if reusable || (!checked.is_empty() && !populate_sets) {
        fingerprint::inputs(router, &options).unwrap_or_default()
    } else {
        String::new()
    };
    if !checked.is_empty() {
        if !populate_sets && fingerprint::matches(checked, &inputs) {
            log("info","Using the sing-box configuration checked before the restart: nothing it was generated from has changed");
            let result = publish(router, checked, &config);
            stage::discard(checked, false);
            result?;
            println!("{deferred}");
            return Ok(());
        }
        log("info","Generating the sing-box configuration again: the one checked before the restart no longer matches what it is generated from");
        stage::discard(checked, false);
    }
    let generation = Generation(Temp::new()?);
    let path = &generation.0 .0;
    let out = Temp::new()?;
    let status = redirected(
        router
            .module("singbox/generator", &["generate-config", path])
            .args(&options),
        &out.0,
    )?;
    if status != 0 || failure("generate") {
        let reason = reason(&out.0, status.max(1));
        return Err(fatal(&format!(
            "Failed to generate sing-box configuration: {reason}"
        )));
    }
    log_lines(&read(&out.0), "warn", "sing-box config generator: ");
    if !live(&mut router.module(
        "singbox/ruleset_cache",
        &["materialize-config", path, "cache-only", &config],
    )) {
        return Err(fatal(
            "Failed to materialize remote rule sets into the persistent local cache. Aborted.",
        ));
    }
    let (status, message) = if failure("check") {
        (1, "injected sing-box configuration check failure".into())
    } else {
        check(path, &out.0)?
    };
    if status != 0 {
        return Err(fatal(&format!(
            "Generated sing-box configuration is invalid: {message}. Aborted."
        )));
    }
    if populate_sets && !populate(router, &deferred) {
        return Err(fatal("Failed to update nftables runtime sets from the generated sing-box configuration. Aborted."));
    }
    if stage.is_empty() {
        publish(router, path, &config)?;
    } else {
        let stable = reusable
            && !inputs.is_empty()
            && exists(format!("{path}.offline"))
            && fingerprint::inputs(router, &options).is_ok_and(|v| v == inputs);
        remove_file(format!("{stage}.fingerprint"));
        require(remove_tree(stage::cache(stage)))?;
        ensure_parent(Path::new(stage))?;
        require(run("mv", &["-f", path, stage]))?;
        if exists(stage::cache(path)) {
            require(run(
                "mv",
                &["-f", &stage::cache(path), &stage::cache(stage)],
            ))?;
        }
        if stable {
            let _ = fingerprint::record(stage, &inputs);
        }
    }
    println!("{deferred}");
    Ok(())
}

pub(super) fn action(router: &Router, argv: &[&str]) -> Result<u8> {
    let Some((&mode, args)) = argv.split_first() else {
        return Ok(1);
    };
    let (a, b) = (arg(args, 0), arg(args, 1));
    match mode {
        "init-config" | "prepare-config-stage" => {
            initialize(router, mode == "prepare-config-stage", args)?
        }
        "commit-config-stage" => stage::commit(router, a, b)?,
        "restore-config-stage" | "restore-dns-config" => {
            stage::restore(router, a, mode == "restore-dns-config")?
        }
        "discard-config-stage" | "discard-config-backup" => {
            require(stage::discard(a, mode.ends_with("backup")))?
        }
        "save-config-file-fixture" => stage::save(router, a, b)?,
        "publish-section-cache-fixture" => stage::publish_cache(a, "")?,
        "check-config-fixture" => {
            let (status, why) = check(a, b)?;
            if !why.is_empty() {
                println!("{why}");
            }
            return Ok(status);
        }
        "generator-failure-reason-fixture" => println!("{}", reason(a, b.parse().unwrap_or(1))),
        "patch-dns-config" => stage::patch_dns(router, a)?,
        "list-bootstrap-start" => bootstrap::start(router, args.first().copied())?,
        "list-bootstrap-stop" => bootstrap::stop()?,
        _ => return service::action(router, mode, args),
    }
    Ok(0)
}
