//! A single, detached native process owns both locks from before the
//! response to the final status. Linux keeps the executable mapped even
//! when the manager removes prokop-core itself.
use super::*;
use std::{os::unix::fs::MetadataExt, time::Duration};
mod cleanup;
mod runtime;

const MODULE: &str = "components/uninstall";
const RUN: &str = "var/run/prokop";
const LOCK: &str = "full-uninstall.lock";
const ACTION: &str = "component-action.lock";
const PACKAGES: &[&str] = &[
    "luci-i18n-prokop-ru",
    "luci-app-prokop",
    "prokop",
    "prokop-core",
    "sing-box",
    "sing-box-tiny",
    "sing-box-extended",
];

pub(super) fn writes_config(module: &str, op: &str) -> bool {
    matches!(
        (module, op),
        (
            "config/snapshots",
            "create" | "delete" | "restore" | "apply" | "confirm-working" | "clear" | "retention"
        ) | (
            "autotune/apply",
            "apply" | "rollback" | "observe" | "confirm"
        ) | ("autotune/isolation", "run" | "tune" | "cleanup")
            | (
                "autotune/manager",
                "run"
                    | "run-async"
                    | "run-job"
                    | "if-due"
                    | "apply"
                    | "apply-async"
                    | "apply-job"
                    | "rollback"
                    | "policy-set"
                    | "target-set"
                    | "target-remove"
            )
            | ("config/urltest_override", "save" | "reset")
    )
}

fn lock_dir() -> PathBuf {
    env::var_os("PROKOP_FULL_UNINSTALL_LOCK")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env_or("PROKOP_UNINSTALL_ROOT", "/"))
                .join(RUN)
                .join(LOCK)
        })
}
pub(super) fn busy(router: &Router) -> bool {
    let dir = lock_dir();
    if !dir.is_dir() {
        return false;
    }
    let pid = lock::owner(&dir);
    if pid.is_empty() {
        return lock::busy(dir);
    }
    process::Identity {
        pid,
        ticks: String::new(),
    }
    .module(router, MODULE, "worker", false, false)
}

fn root() -> Result<PathBuf> {
    let root = PathBuf::from(env_or("PROKOP_UNINSTALL_ROOT", "/"));
    require(root.is_absolute())?;
    let base = root.canonicalize()?;
    require(base == root)?;
    Ok(base)
}
fn job(root: &Path, name: &str) -> Result<PathBuf> {
    require(
        name.strip_prefix("prokop-uninstall.")
            .is_some_and(|id| id.len() == 6 && id.bytes().all(|b| b.is_ascii_alphanumeric())),
    )?;
    let dir = root.join("tmp").join(name);
    let meta = fs::symlink_metadata(&dir)?;
    require(meta.is_dir() && meta.mode() & 0o077 == 0 && dir.canonicalize()?.starts_with(root))?;
    Ok(dir)
}
fn start(router: &Router) -> Result<String> {
    let root = root()?;
    for name in ["tmp", "www", RUN, "etc/uci-defaults"] {
        let dir = root.join(name);
        fs::create_dir_all(&dir)?;
        require(dir.canonicalize()?.starts_with(&root))?;
    }
    let prefix = root.join("tmp/prokop-uninstall");
    let mut tmp = TempDir::new(prefix.to_str().ok_or_else(failed)?)?;
    let id = tmp
        .0
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(failed)?
        .to_owned();
    let dir = job(&root, &id)?;
    let log = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(dir.join("output.log"))?;
    let binary = env::current_exe()?;
    let lib = router.modules();
    let mut child = detached(
        binary.to_str().ok_or_else(failed)?,
        &[
            "router-v1",
            MODULE,
            lib.to_str().ok_or_else(failed)?,
            "worker",
            &id,
        ],
    )
    .stdout(log.try_clone()?)
    .stderr(log)
    .spawn()?;
    // The starter never writes a PID for the worker. An early failure
    // cannot recreate a lock that another operation has already acquired.
    loop {
        if dir.join("started").is_file() {
            tmp.0.clear();
            return Ok(format!("/{id}.json"));
        }
        if child.try_wait()?.is_some() {
            if dir.join("started").is_file() {
                continue;
            }
            let reason = read(dir.join("output.log"));
            return Err(invalid(if reason.contains("component action") {
                "Another component action is running"
            } else if reason.contains("already running") {
                "Removal is already running"
            } else {
                "Could not start full removal"
            }));
        }
        std::thread::sleep(Duration::from_millis(15))
    }
}
pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    match args {
        ["start"] => match start(router) {
            Ok(url) => {
                println!("{}", json!({"success":true,"status_url":url}));
                Ok(0)
            }
            Err(Failure(_, msg)) => {
                println!("{}", json!({"success":false,"message":msg}));
                Ok(1)
            }
        },
        ["worker", id] => Removal::worker(router, id),
        _ => Err(invalid("expected start")),
    }
}

struct Removal<'a> {
    router: &'a Router,
    root: PathBuf,
    status: PathBuf,
    phase: &'static str,
    left: Vec<(String, String)>,
}
impl Removal<'_> {
    fn worker(router: &Router, id: &str) -> Result<u8> {
        let root = root()?;
        let dir = job(&root, id)?;
        let status = root.join(format!("www/{id}.json"));
        let boot = root.join(format!("etc/uci-defaults/99_{id}"));
        let _lock = lock::Owner::take(lock_dir(), |key| {
            lock::record_owner(key)
                .is_some_and(|owner| owner.module(router, MODULE, "worker", false, false))
        })
        .map_err(|_| invalid("Removal is already running"))?;
        let _component = lock::Guard::try_acquire(root.join(RUN).join(ACTION))
            .ok_or_else(|| invalid("Another component action is running"))?;
        let mut work = Removal {
            router,
            root,
            status,
            phase: "preflight",
            left: vec![],
        };
        require(!work.status.try_exists()? && !boot.try_exists()?)?;
        // uci-defaults is sourced once after an interrupted shutdown.
        let quoted = work.status.to_string_lossy().replace('\'', "'\\''");
        durable(&boot, format!("rm -f '{quoted}' '{quoted}.new'\n"), 0o600)?;
        work.state("running")?;
        checked_file(dir.join("started"), "")?;
        let result = work.run();
        let code = if let Err(Failure(_, message)) = result {
            eprintln!("Full removal failed during {}: {message}", work.phase);
            work.state("failed")?;
            1
        } else {
            work.phase = "complete";
            work.state("complete")?;
            0
        };
        drop(_component);
        drop(_lock);
        // The diagnostic log is private and stays in tmpfs until reboot.
        // Don't require an installed executable to expire the public status.
        if (work.root == Path::new("/") || work.tool("sleep")) && run("sleep", &["300"]) {
            remove_file(work.status);
            remove_file(boot);
        }
        Ok(code)
    }
    fn live(&self) -> bool {
        self.root == Path::new("/") || env_or("PROKOP_UNINSTALL_LIVE", "") == "1"
    }
    fn tool(&self, program: &str) -> bool {
        which(program).is_some_and(|p| {
            self.root == Path::new("/")
                || p.starts_with(self.root.parent().unwrap_or(&self.root))
                || p.starts_with(&self.root)
        })
    }
    fn state(&self, state: &str) -> Result<()> {
        let mut value = json!({"state":state,"phase":self.phase});
        if !self.left.is_empty() {
            value["left"] = json!(self
                .left
                .iter()
                .map(|i| i.0.as_str())
                .collect::<Vec<_>>()
                .join(","));
        }
        durable(&self.status, format!("{value}\n"), 0o644)?;
        Ok(())
    }
    fn phase(&mut self, name: &'static str) -> Result<()> {
        self.phase = name;
        self.state("running")
    }
    fn run(&mut self) -> Result<()> {
        let mirror = env::var("PROKOP_MIRROR_BASE_URL").unwrap_or_else(|_| {
            self.router
                .settings()
                .unwrap_or_default()
                .s("mirror_base_url")
        });
        let feeds = feeds::Plan::originals(&self.root, &mirror)?;
        let (pkg, del) = if self.tool("apk") {
            ("apk", "del")
        } else if self.tool("opkg") {
            ("opkg", "remove")
        } else {
            return Err(invalid("No package manager"));
        };
        self.transactions()?;
        self.phase("stop")?;
        self.stop()?;
        self.phase("repositories")?;
        feeds.restore(&self.root)?;
        self.phase("packages")?;
        let installed = |name: &str| {
            if pkg == "apk" {
                quiet(pkg, &["info", "-e", name])
            } else {
                output(pkg, &["status", name])
                    .lines()
                    .any(|s| s.starts_with("Status: ") && s.trim_end().ends_with(" installed"))
            }
        };
        let packages = || compat::PACKAGES.into_iter().chain(PACKAGES.iter().copied());
        let mut remove = vec![del];
        remove.extend(packages().filter(|p| installed(p)));
        if remove.len() > 1 && !run(pkg, &remove) {
            return Err(invalid("package removal failed"));
        }
        if let Some(name) = packages().find(|p| installed(p)) {
            return Err(invalid(format!("Package was not removed: {name}")));
        }
        self.phase("files")?;
        self.cleanup()?;
        self.leftovers(true)?;
        let keep = ["zapret", "zapret2", "byedpi"]
            .into_iter()
            .filter(|p| installed(p))
            .collect::<Vec<_>>()
            .join(" ");
        if !keep.is_empty() {
            eprintln!("Still installed: {keep}. Re-enable the services or remove them with {pkg} {del} {keep}");
        }
        Ok(())
    }
}
