//! Per-rule service ownership. Keep supervisor snapshots compatible with
//! earlier releases. Never execute a program path supplied by a snapshot.
pub(super) mod check;
mod ownership;
pub(super) mod queue;
pub(super) mod report;
mod status;
mod supervisor;
pub(super) mod validation;
use super::*;
use process::{argv, stat_field, ticks, Identity};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

pub(super) fn listen() -> String {
    env_or("BYEDPI_LISTEN_ADDRESS", "127.0.0.1")
}
pub(super) fn port(index: usize) -> Result<u16> {
    number_env("BYEDPI_PORT_BASE", 1080)
        .checked_add(index as u64)
        .and_then(|n| u16::try_from(n).ok())
        .filter(|v| *v != 0)
        .ok_or_else(failed)
}
pub(super) fn mark(kind: &str, index: usize) -> Result<u32> {
    let (key, default) = match kind {
        "zapret" => ("ZAPRET_ROUTE_MARK_BASE", "0x01000000"),
        "zapret2" => ("ZAPRET2_ROUTE_MARK_BASE", "0x02000000"),
        _ => return Err(failed()),
    };
    let offset = u32::try_from(index + 1).map_err(|_| failed())?;
    num(&env_or(key, default))
        .and_then(|n| n.checked_add(offset))
        .ok_or_else(failed)
}
fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}
struct Provider<'a> {
    router: &'a Router,
    kind: &'a str,
    module: String,
    config: Value,
    pid: PathBuf,
    children: PathBuf,
    logs: PathBuf,
    bin: String,
}
pub(super) fn runtime_status(router: &Router, kind: &str) -> Value {
    Provider::new(router, kind, "status")
        .map(|p| p.status())
        .unwrap_or_default()
}
pub(super) fn package_version(router: &Router, name: &str) -> String {
    Provider::new(router, name, "package-version")
        .map(|p| p.version())
        .unwrap_or_default()
}
struct Rule {
    name: String,
    number: u16,
    options: String,
}
impl<'a> Provider<'a> {
    fn new(router: &'a Router, kind: &'a str, mode: &str) -> Result<Self> {
        let config = router.data(
            "provider",
            json!({"kind":kind,"lib":router.modules(),
            "sections":matches!(mode,"status"|"enabled-rule-count"|"start-runtime")}),
        )?;
        let p = Self {
            router,
            kind,
            module: format!("providers/{kind}/runtime"),
            pid: config.s("pid_dir").into(),
            children: config.s("child_pid_dir").into(),
            logs: config.s("log_dir").into(),
            bin: config.s("binary"),
            config,
        };
        require(
            !p.bin.is_empty()
                && [&p.pid, &p.children, &p.logs].iter().all(|path| {
                    path.file_name().is_some()
                        && !path
                            .components()
                            .any(|c| c == std::path::Component::ParentDir)
                }),
        )?;
        Ok(p)
    }
    fn bye(&self) -> bool {
        self.kind == "byedpi"
    }
    fn sections(&self) -> impl Iterator<Item = &Value> {
        self.config
            .items("sections")
            .iter()
            .filter(|s| s["action"] == self.kind && s.flag("enabled", true))
    }
    fn available(&self) -> bool {
        executable(self.config.s("provider_bin"))
    }
    fn standalone(&self, mode: &str) -> bool {
        let init = self.config.s("service_init");
        exists(&init) && quiet(&init, &[mode])
    }
    fn parent(&self, name: &str) -> PathBuf {
        self.pid.join(format!("{name}.pid"))
    }
    fn child(&self, name: &str) -> PathBuf {
        self.children.join(format!("{name}.pid"))
    }
    fn log_path(&self, name: &str) -> PathBuf {
        self.logs.join(format!("{name}.log"))
    }
    fn script(&self) -> String {
        self.router
            .modules()
            .join(format!("{}.uc", self.module))
            .to_string_lossy()
            .into_owned()
    }
    fn dirs(&self) -> Result<()> {
        for dir in [&self.pid, &self.children, &self.logs] {
            cache::private_dir(dir)?;
        }
        Ok(())
    }
    fn plan(&self) -> Result<Vec<Rule>> {
        let mut plan = Vec::new();
        let mut seen = BTreeSet::new();
        let cfg = &self.config;
        for (index, s) in self.sections().enumerate() {
            let name = s.s(".name");
            require(valid_name(&name) && seen.insert(name.clone()))?;
            let mut options =
                validation::normalize(&s.s(&cfg.s("strategy_option")), &cfg.s("default_strategy"));
            let (legacy, base) = (cfg.s("legacy_runtime_base"), cfg.s("provider_base_dir"));
            if !legacy.is_empty() && !base.is_empty() {
                options = options.replace(&legacy, &base);
            }
            let result = validation::check(self.kind, &options, &cfg.s("legacy_default_strategy"));
            if result["valid"] != true {
                let which = if self.bye() {
                    "ByeDPI".into()
                } else {
                    cfg.s("binary_name")
                };
                let reason = result.s("message");
                log(
                    "fatal",
                    &format!("Invalid {which} strategy for rule '{name}': {reason}"),
                );
                return Err(failed());
            }
            let number = if self.bye() {
                port(index)?
            } else {
                require((index as i64) < cfg.number("queue_range_size", 0))?;
                mark(self.kind, index)?;
                u16::try_from(cfg.number("queue_base", 0).saturating_add(index as i64))
                    .map_err(|_| failed())?
            };
            plan.push(Rule {
                name,
                number,
                options,
            });
        }
        Ok(plan)
    }
    fn start(&self) -> Result<()> {
        let plan = self.plan()?;
        if !plan.is_empty() && !self.available() {
            log(
                "fatal",
                &format!(
                    "{} is required by enabled rules but is not executable. Aborted.",
                    self.config.s("binary_name")
                ),
            );
            return Err(failed());
        }
        if self.bye() && !plan.is_empty() {
            if self.standalone("enabled") {
                log("warn","Standalone byedpi service is enabled. Prokop manages ciadpi itself for action 'byedpi'; disable standalone byedpi autostart to avoid boot-time port conflicts.");
            }
            if self.standalone("status") {
                log("info","Stopping standalone byedpi service before starting Prokop-managed ciadpi runtime");
                self.standalone("stop");
                if !supervisor::poll(1, || !self.standalone("status")) {
                    log("fatal","Standalone byedpi service is still running and may conflict with Prokop-managed ciadpi runtime. Aborted.");
                    return Err(failed());
                }
            }
        }
        self.stop(false)?;
        if !plan.is_empty() {
            self.launch(plan)?;
        }
        Ok(())
    }
}

pub(super) fn action(router: &Router, kind: &str, args: &[&str]) -> Result<u8> {
    let mode = arg(args, 0);
    let provider = Provider::new(router, kind, mode)?;
    let path = Path::new(arg(args, 1));
    match mode {
        "start-runtime" => provider.start()?,
        "stop-runtime" => provider.stop(false)?,
        "stop-owned-runtime" => provider.stop(true)?,
        "supervisor" => provider.supervisor(&args[1..])?,
        "snapshot-runtime" => provider.snapshot(path)?,
        "preflight-runtime" => {
            provider.preflight(path)?;
        }
        "restore-runtime" => {
            let plan = provider.preflight(path)?;
            provider.stop(true)?;
            provider.launch(plan)?;
        }
        "status" => println!("{}", json_text(&provider.status())),
        "check" => println!(
            "{}",
            json_text(&json!({
                format!("{kind}_installed"):provider.available(),
                format!("{kind}_package_installed"):provider.installed(kind),
                format!("{kind}_provider_path"):provider.config["provider_bin"]
            }))
        ),
        "installed" | "provider-available" => require(provider.available())?,
        "package-installed" => require(provider.installed(kind))?,
        "package-version" => println!("{}", provider.version()),
        "enabled-rule-count" => println!("{}", provider.sections().count()),
        _ => return Err(failed()),
    }
    Ok(0)
}
