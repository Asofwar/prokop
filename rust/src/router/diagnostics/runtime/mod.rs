//! Diagnostics share the same projections and masks as the CLI. Progress
//! belongs to a TTY. Machine clients receive only the requested payload.
use super::*;
use std::io::IsTerminal;
mod checks;
mod dns;
mod info;
mod report;
mod sections;

fn progress(message: &str) {
    if io::stdout().is_terminal() {
        let time = output("date", &["+%Y-%m-%d %H:%M:%S"]);
        println!(
            "\x1b[0;36m[{}]\x1b[0m \x1b[0;32m{message}\x1b[0m",
            time.trim_end()
        )
    }
}
fn problem(message: &str, inline: bool) -> u8 {
    if io::stdout().is_terminal() {
        progress(message)
    } else if inline {
        println!("{message}")
    } else {
        eprintln!("{message}")
    }
    1
}
fn payload(cmd: &mut Command) -> String {
    cmd.output()
        .map(|r| {
            String::from_utf8_lossy(&r.stdout)
                .trim_end_matches(['\n', '\r'])
                .into()
        })
        .unwrap_or_default()
}
fn module(router: &Router, id: &str, args: &[&str]) -> String {
    payload(&mut router.module(id, args))
}
fn constants(router: &Router) -> Result<Value> {
    router.data("constants", json!({}))
}
fn path() -> String {
    env_or("PROKOP_CONFIG", &format!("/etc/config/{}", uci::package()))
}
fn show(router: &Router, sb: bool, visibility: &str, inline: bool) -> Result<u8> {
    let file = if sb {
        progress("Current sing-box configuration:");
        router.settings()?.s("config_path")
    } else {
        path()
    };
    let Ok(data) = fs::read_to_string(&file) else {
        return Ok(problem("Configuration file not found", inline));
    };
    if visibility == "raw" {
        print!("{data}")
    } else if sb {
        checks::show_masked(parsed(&data))
    } else {
        print!("{}", status::mask::config(&data, "prokop-config-masked")?)
    }
    Ok(0)
}
fn metadata(router: &Router, section: &str, outbound: bool) {
    let cache = |args: &[&str]| router.module("subscription/cache", args);
    silent(&mut cache(&["ensure-runtime-dirs"]));
    let (kind, op) = if outbound {
        ("outbound-metadata-path", "get-outbound-metadata")
    } else {
        ("subscription-metadata-path", "get-subscription-metadata")
    };
    let valid = !section.is_empty() && !section.contains('/') && !section.contains("..");
    let data = valid
        .then(|| payload(&mut cache(&[kind, section])))
        .filter(|s| !s.is_empty())
        .and_then(|file| {
            capture(&mut cache(&[
                op,
                &runtime_file("PROKOP_SECTION_CACHE_DIR", "section-cache"),
                section,
                &file,
            ]))
        });
    let content = data.filter(|s| !s.is_empty()).unwrap_or_else(|| {
        if outbound {
            capture(&mut cache(&["empty-outbound-metadata"])).unwrap_or_default()
        } else {
            "{}\n".into()
        }
    });
    print!("{content}")
}
fn service(router: &Router, sb: bool) -> Value {
    let age = env_or("PROKOP_RUNTIME_STABLE_MIN_AGE", "2");
    let mut cmd = if sb {
        state(router, &["sing-box-service-stable", &age])
    } else {
        state(
            router,
            &[
                "prokop-stably-running",
                &env_or("RT_TABLE_NAME", "prokop"),
                &env_or("NFT_TABLE_NAME", "ProkopTable"),
                &env_or("NFT_FAKEIP_MARK", "0x04000000"),
                &age,
            ],
        )
    };
    let running = silent(&mut cmd);
    let name = if sb {
        "sing-box".to_string()
    } else {
        env_or("PROKOP_SERVICE_NAME", "prokop")
    };
    let enabled = executable(format!("/etc/rc.d/S99{name}"));
    let configured = silent(&mut router.module("dns/apply", &["has-prokop-dns"]));
    let label = match (running, enabled) {
        (true, true) => "running & enabled",
        (true, false) => "running but disabled",
        (false, true) => "stopped but enabled",
        (false, false) => "stopped & disabled",
    };
    let mut data = json!({"running":u8::from(running),"enabled":u8::from(enabled),"status":label,"dns_configured":u8::from(configured)});
    if !sb {
        let by_user = !running
            && fs::read_to_string(stop_file()).is_ok_and(|s| {
                s.lines()
                    .find_map(|l| l.strip_prefix("by="))
                    .is_none_or(|by| by == "user")
            });
        data["stopped_by_user"] = u8::from(by_user).into();
        data["not_started"] = u8::from(
            !running
                && !by_user
                && !exists(runtime_file("PROKOP_EXPLICIT_START_FILE", "start.explicit")),
        )
        .into()
    }
    data
}
fn logs(sb: bool) -> u8 {
    if which("logread").is_none() {
        return problem("Error: logread command not found", false);
    }
    let raw = payload(&mut command("logread", &[]));
    if status::render::logs(&raw, sb.then_some("sing-box"), if sb { 100 } else { 500 }) != 0 {
        return problem(
            if sb {
                "sing-box logs not found"
            } else {
                "Logs not found"
            },
            false,
        );
    }
    0
}

pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let (mode, a, b) = (arg(args, 0), arg(args, 1), arg(args, 2));
    let data = match mode {
        "clash-api" | "clash-api-ready" => return Ok(clash::action(router, args)),
        "proxy-outbounds-signature" | "automatic-latency-test" => {
            return latency::action(router, args)
        }
        "show-config" | "show-sing-box-config" => {
            return show(router, mode == "show-sing-box-config", a, false)
        }
        "show-version" => {
            println!("{}", constants(router)?.s("PROKOP_VERSION"));
            return Ok(0);
        }
        "show-sing-box-version" => {
            println!("{}", module(router, "singbox/runtime", &["version"]));
            return Ok(0);
        }
        "get-readonly-config-sections" => sections::readonly(router)?,
        "get-dashboard-runtime-metadata" => sections::dashboard(router)?,
        "get-status" | "get-sing-box-status" => service(router, mode == "get-sing-box-status"),
        "get-outbound-metadata" | "get-subscription-metadata" => {
            metadata(router, a, mode == "get-outbound-metadata");
            return Ok(0);
        }
        "get-system-info" => info::get(router)?,
        "check-logs" | "check-sing-box-logs" => return Ok(logs(mode == "check-sing-box-logs")),
        "prokop-logs-fixture" => return Ok(status::render::logs(&input(), None, 500)),
        "validate-nfqws-strategy-json" | "validate-nfqws2-strategy-json" => {
            let legacy = constants(router)?.s("ZAPRET_LEGACY_DEFAULT_NFQWS_OPT");
            if mode.contains("nfqws2") {
                providers::validation::action("zapret2", &["validate-json", "nfqws2", a])?;
            } else {
                providers::validation::action("zapret", &["validate-json", "nfqws", a, &legacy])?;
            }
            return Ok(0);
        }
        "check-zapret-runtime"
        | "check-zapret2-runtime"
        | "check-byedpi-runtime"
        | "get-zapret-status"
        | "get-zapret2-status"
        | "get-byedpi-status" => {
            let provider = mode.split('-').nth(1).unwrap_or_default();
            let op = if mode.starts_with("get-") {
                "status"
            } else {
                "check"
            };
            return Ok(execute(
                &mut router.module(&format!("providers/{provider}/runtime"), &[op]),
            ));
        }
        "neutralize-zapret-defaults" => {
            log("info","Standalone zapret is not neutralized automatically; Prokop uses /opt/zapret/nfq/nfqws as an external provider and manages only its own NFQUEUE range.");
            return Ok(0);
        }
        "check-proxy" => return checks::proxy(router),
        "nft-rule-set-statistics" => {
            checks::statistics(&constants(router)?);
            return Ok(0);
        }
        "check-nft" => return checks::nft(router),
        "check-nft-rules" => checks::nft_rules(&constants(router)?),
        "check-sing-box" => checks::singbox(router)?,
        "sing-box-standard-ports-listening-fixture" => return checks::ports_fixture(router),
        "check-fakeip" => checks::fakeip(router)?,
        "check-dns-available" => dns::check(router)?,
        "global-check" => return report::global(router, a, b),
        "support-report" => return report::masked(router),
        "support-report-unredacted" => return report::support(router),
        _ => {
            eprintln!("Usage: diagnostics/runtime.uc <operation> ...");
            return Ok(1);
        }
    };
    println!("{}", json_text(&data));
    Ok(0)
}
