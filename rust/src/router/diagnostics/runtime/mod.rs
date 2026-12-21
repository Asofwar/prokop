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
const SB: &str = "singbox/runtime";
fn version(router: &Router) -> String {
    router.text(SB, &["version"], || {
        singbox::service::Binary::new(router).version()
    })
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
fn service(router: &Router, sb: bool) -> Value {
    let running = if sb {
        router.check(
            "service/state",
            &[
                "sing-box-service-stable",
                &env_or("PROKOP_RUNTIME_STABLE_MIN_AGE", "2"),
            ],
        )
    } else {
        state::running(router)
    };
    let name = if sb {
        "sing-box".to_string()
    } else {
        env_or("PROKOP_SERVICE_NAME", "prokop")
    };
    let enabled = executable(format!("/etc/rc.d/S99{name}"));
    let configured = router.check("dns/apply", &["has-prokop-dns"]);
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
            println!("{}", version(router));
            return Ok(0);
        }
        "get-readonly-config-sections" => sections::readonly(router)?,
        "get-dashboard-runtime-metadata" => sections::dashboard(router)?,
        "get-status" | "get-sing-box-status" => service(router, mode == "get-sing-box-status"),
        "get-outbound-metadata" | "get-subscription-metadata" => {
            subscriptions::current_metadata(a, mode == "get-outbound-metadata")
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
            return Ok(router.invoke(&format!("providers/{provider}/runtime"), &[op]));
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
            eprintln!("Usage: diagnostics/runtime <operation> ...");
            return Ok(1);
        }
    };
    println!("{}", json_text(&data));
    Ok(0)
}
