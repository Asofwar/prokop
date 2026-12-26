//! Each invocation owns one operation, including its failure path. Never
//! signal "try the other backend" after a write or a service transition.
mod account;
mod autotune;
mod cache;
mod compat;
mod components;
pub(crate) fn install(args: &[OsString]) -> ExitCode {
    let Some(opts) = args.iter().map(|s| s.to_str()).collect::<Option<Vec<_>>>() else {
        return ExitCode::from(2);
    };
    execute_handler(
        &Router::native("/usr/lib/prokop"),
        "components/install",
        &opts,
    )
}
mod config;
mod cron_line;
mod diagnostics;
mod experiments;
mod feeds;
mod interrupt;
mod migration;
mod notify;
mod retention;
mod snapshots;
mod uninstall;
mod validation;

mod torrserver;

pub(super) mod cli;
mod commands;
mod core;

mod node_probe;
mod packages;
mod providers;
mod routing;
mod rules;
mod ruleset_cache;
mod subscriptions;
mod updates;

mod failover;
mod fw_watch;
mod initd;
mod ip_command;
mod killswitch;
mod lifecycle;
mod lock;
mod native;
mod network;
mod package;
mod priority;
mod probe;
mod recovery;
mod reload;
mod state;
mod ui;

mod dns;
#[cfg(feature = "test-fixtures")]
mod fixtures;
mod nft;
mod process;
mod schema;
mod singbox;
mod system;
mod uci;
use system::*;
mod generator;
use crate::{as_string, json_text};
use config::*;
use serde_json::{json, Value};
use std::{
    env,
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{self, BufRead, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

struct Router {
    lib: PathBuf,
    // Anchor the /proc tick counter once for every nested status poll.
    started: std::time::Instant,
}

#[derive(Debug)]
struct Failure(u8, String);

type Result<T> = std::result::Result<T, Failure>;

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self(1, error.to_string())
    }
}

fn invalid(reason: impl Into<String>) -> Failure {
    Failure(2, reason.into())
}

// The capability response and dispatch must agree even for a partial upgrade.
type Handler = fn(&Router, &[&str]) -> Result<u8>;
fn handler(module: &str) -> Option<Handler> {
    Some(match module {
        "providers/nfqueue/validator" => |_, a| providers::validation::action("nfqueue", a),
        "providers/byedpi/validator" => |_, a| providers::validation::action("byedpi", a),
        "providers/zapret/validator" => |_, a| providers::validation::action("zapret", a),
        "providers/zapret2/validator" => |_, a| providers::validation::action("zapret2", a),
        "providers/status" => providers::report::action,
        "providers/nfqueue/check" => providers::check::action,
        "providers/zapret/check" => providers::check::action,
        "providers/zapret2/check" => providers::check::action,
        "experiments/profiles" => experiments::profiles,
        "experiments/smart_detect" => experiments::smart,
        "notify/manager" => notify::action,
        "diagnostics/health" => diagnostics::health_status,
        "core/clock" => diagnostics::clock::action,
        "diagnostics/connectivity" => diagnostics::connectivity::action,
        "diagnostics/service_probe" => diagnostics::service_probe::action,
        "diagnostics/delivery" => diagnostics::delivery::action,
        "diagnostics/environment" => diagnostics::environment::action,
        "diagnostics/traffic" => diagnostics::traffic::action,
        "diagnostics/alice" => diagnostics::alice::action,
        "autotune/catalog" => autotune::catalog::action,
        "diagnostics/route_trace" => diagnostics::trace::action,
        "diagnostics/status" => diagnostics::status::action,
        "diagnostics/runtime" => diagnostics::runtime::action,
        "config/urltest_override" => config::urltest::action,
        "config/scenarios" => config::scenarios::action,
        "config/migration" => migration::action,
        "config/snapshots" => snapshots::action,
        "config/validator" => validation::action,
        "autotune/select" => autotune::select::action,
        "autotune/probe" => autotune::probe::action,
        "autotune/contract" => autotune::contract::action,
        "autotune/isolation" => autotune::isolation::action,
        "autotune/apply" => autotune::apply::action,
        "autotune/manager" => autotune::manager::action,
        "components/uninstall" => uninstall::action,
        "components/install" => components::action::install,
        "components/action" => components::action::action,
        "components/updater" => components::updater,
        "components/updates" => updates::action,
        "core/constants" => core::constants,
        "core/helpers" => core::helpers,
        "core/packages" => packages::action,
        "core/pidfile_cli" => core::record,
        "dns/apply" => dns::action,
        "killswitch/runtime" => killswitch::action,
        "nft/apply" => nft::dispatch,
        "providers/byedpi/runtime" => |r, a| providers::action(r, "byedpi", a),
        "providers/zapret/runtime" => |r, a| providers::action(r, "zapret", a),
        "providers/zapret2/runtime" => |r, a| providers::action(r, "zapret2", a),
        "routing/rulesets" => rules::action,
        "service/feeds" => feeds::action,
        "service/fw_watch" => fw_watch::action,
        "service/initd" => initd::action,
        "service/lifecycle" => lifecycle::action,
        "service/package" => package::action,
        "service/reload" => reload::action,
        "service/state" => state::action,
        "service/ui" => ui::action,
        "singbox/dns_failover" => failover::action,
        "singbox/generator" => generator::run,
        "singbox/group_preview" => generator::preview::action,
        "singbox/node_probe" => node_probe::action,
        "singbox/pin_guard" => priority::pin::action,
        "singbox/temporary_node" => priority::temporary::action,
        "singbox/priority" => priority::action,
        "singbox/providers" => singbox::providers::action,
        "singbox/ruleset_cache" => ruleset_cache::action,
        "singbox/rulesets" => rules::reference,
        "singbox/runtime" => singbox::action,
        "subscription/cache" => subscriptions::action,
        "subscription/parser" => subscriptions::parser::action,
        "torrserver/direct" => torrserver::direct,
        "torrserver/manager" => torrserver::manager,
        #[cfg(feature = "test-fixtures")]
        "tests/fixtures" => fixtures::action,
        _ => return None,
    })
}
fn supported(module: &str) -> bool {
    handler(module).is_some()
}

pub(super) fn dispatch(args: &[OsString]) -> ExitCode {
    let Some((mode, rest)) = args.split_first() else {
        return ExitCode::from(2);
    };
    if mode == "supports" {
        let module = rest.first().and_then(|s| s.to_str()).unwrap_or_default();
        if supported(module) && rest.len() == 1 {
            println!("{}", json!({"kind":module,"version":1}));
            return ExitCode::SUCCESS;
        }
        return ExitCode::from(2);
    }
    let [lib, rest @ ..] = rest else {
        return ExitCode::from(2);
    };
    if !Path::new(lib).is_absolute() {
        return ExitCode::from(2);
    }
    let Some(argv) = rest.iter().map(|s| s.to_str()).collect::<Option<Vec<_>>>() else {
        return ExitCode::from(2);
    };
    let router = Router::native(lib);
    let name = mode.to_str().unwrap_or_default();
    if !ui::actions::ready(name, &argv) {
        return ExitCode::FAILURE;
    }
    execute_handler(&router, name, &argv)
}
fn execute_handler(router: &Router, mode: &str, argv: &[&str]) -> ExitCode {
    ExitCode::from(report(router.operation(mode, argv)))
}

fn report(status: Result<u8>) -> u8 {
    match status {
        Ok(code) => code,
        Err(Failure(code, message)) => {
            if !message.is_empty() {
                eprintln!("{message}");
            }
            code
        }
    }
}

impl Router {
    fn operation(&self, mode: &str, argv: &[&str]) -> Result<u8> {
        let Some(run) = handler(mode) else {
            return Ok(2);
        };
        if uninstall::writes_config(mode, arg(argv, 0)) && uninstall::busy(self) {
            return Err(Failure(1, "Prokop full removal is in progress".into()));
        }
        #[cfg(feature = "test-fixtures")]
        if let Some(status) = fixtures::stub(self, mode, argv) {
            return Ok(status);
        }
        run(self, argv)
    }
}

impl Router {
    fn native(root: impl Into<PathBuf>) -> Self {
        Self {
            lib: root.into(),
            started: std::time::Instant::now(),
        }
    }
    fn data(&self, operation: &str, input: Value) -> Result<Value> {
        let mut data = schema::data(self, operation, &input)?;
        if operation == "network" {
            providers::queue::annotate(&mut data)
        }
        Ok(data)
    }
}

fn arg<'a>(args: &[&'a str], i: usize) -> &'a str {
    args.get(i).copied().unwrap_or_default()
}

fn env_or(key: &str, default: &str) -> String {
    env::var(key)
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_owned())
}

fn read_json(path: impl AsRef<Path>) -> Value {
    fs::read(path)
        .ok()
        .and_then(|v| serde_json::from_slice(&v).ok())
        .unwrap_or_default()
}

fn ensure_parent(path: &Path) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    Ok(())
}

// A candidate can contain every proxy password. Create it private and
// confirm its bytes before publishing it in the same directory.
fn replace(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    replace_with(path, mode, |out| out.write_all(bytes))
}

fn replace_with(
    path: &Path,
    mode: u32,
    emit: impl Fn(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    ensure_parent(path)?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    publish_with(path, Path::new(&tmp), emit, mode, false, || Ok(()))
}

fn publish(path: &Path, tmp: &Path, bytes: &[u8], mode: u32, flush: bool) -> io::Result<()> {
    publish_checked(path, tmp, bytes, mode, flush, || Ok(()))
}
fn publish_checked(
    path: &Path,
    tmp: &Path,
    bytes: &[u8],
    mode: u32,
    flush: bool,
    before_rename: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    publish_with(
        path,
        tmp,
        |out| out.write_all(bytes),
        mode,
        flush,
        before_rename,
    )
}

// Replay the same producer against the file. Compare all bytes and EOF
// without allocating a second copy of the candidate.
fn verify_output(
    mut input: impl BufRead,
    emit: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    struct Compare<'a, R>(&'a mut R);
    impl<R: BufRead> Write for Compare<'_, R> {
        fn write(&mut self, expected: &[u8]) -> io::Result<usize> {
            let actual = self.0.fill_buf()?;
            let n = actual.len().min(expected.len());
            if actual[..n] != expected[..n] {
                return Err(io::Error::other("candidate mismatch"));
            }
            self.0.consume(n);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    emit(&mut Compare(&mut input))?;
    if !input.fill_buf()?.is_empty() {
        return Err(io::Error::other("trailing candidate data"));
    }
    Ok(())
}

// Sync only what this transaction changed. A system-wide sync also blocks
// on unrelated writes to USB disks, network mounts and other applications.
fn sync_local(file: &fs::File) -> io::Result<()> {
    #[cfg(feature = "test-fixtures")]
    if let Ok(hook) = env::var("PROKOP_TEST_FLUSH") {
        if !quiet(&hook, &[]) {
            return Err(io::Error::other("simulated flush error"));
        }
    }
    file.sync_all()
}

fn publish_with(
    path: &Path,
    tmp: &Path,
    emit: impl Fn(&mut dyn Write) -> io::Result<()>,
    mode: u32,
    flush: bool,
    before_rename: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    if let Ok(info) = fs::symlink_metadata(path) {
        if !info.is_file() {
            return Err(io::Error::other("destination is not a regular file"));
        }
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(tmp)?;
    let result = (|| {
        emit(&mut file)?;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.flush()?;
        verify_output(io::BufReader::new(fs::File::open(tmp)?), emit)?;
        if flush {
            sync_local(&file)?;
        }
        drop(file);
        before_rename()?;
        fs::rename(tmp, path)?;
        if flush {
            // A failed directory flush cannot undo a successful rename.
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            if let Err(error) = fs::File::open(parent).and_then(|dir| sync_local(&dir)) {
                log(
                    "warn",
                    &format!(
                        "Could not flush directory after saving {}: {error}",
                        path.display()
                    ),
                );
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn private_json(path: impl AsRef<Path>, data: &Value) -> io::Result<()> {
    replace_with(path.as_ref(), 0o600, |out| {
        let mut writer = io::BufWriter::new(out);
        crate::write_json_text(&mut writer, data)?;
        writer.write_all(b"\n")?;
        writer.flush()
    })
}

#[cfg(test)]
mod publication_tests {
    use super::*;

    #[test]
    fn verified_output_must_match_through_eof() {
        let bytes = b"abcdefghijklmnopqrstuvwxyz";
        for (actual, valid) in [
            (&bytes[..], true),
            (&bytes[..25], false),
            (&b"abcdefghijklmnopqrstuvwxyz!"[..], false),
            (&b"abcdefghijklmnopqXstuvwxyz"[..], false),
            (&b""[..], false),
        ] {
            let input = io::BufReader::with_capacity(3, actual);
            let result = verify_output(input, |out| out.write_all(bytes));
            assert_eq!(result.is_ok(), valid);
        }
    }
}
