//! One action owns the lock, its private work directory, the progress
//! file and rollback. Replies are emitted only after recovery is complete.
use super::*;
use std::cmp::Ordering;
use std::time::{Duration, Instant};

mod core_install;
mod installer;
pub(in crate::router) use installer::install;
pub(super) mod download;
mod optional;
pub(in crate::router) use optional::manager_installed;
mod packages;
mod service;
mod settings;
mod torrserver;
mod upgrade;

const RUNTIME: &str = "singbox/runtime";
const STATE: &str = "service/state";
const INITD: &str = "service/initd";
const TS: &str = "torrserver/manager";
const DIRECT: &str = "torrserver/direct";
const SB_INIT: &str = "/etc/init.d/sing-box";
const SB_BIN: &str = "/usr/bin/sing-box";
type Outcome<T = String> = std::result::Result<T, String>;

fn info(msg: &str) {
    log("info", &format!("Updates: {msg}"));
}
fn warn(msg: &str) {
    log("warn", &format!("Updates: {msg}"));
}
fn error(msg: &str) {
    log("error", &format!("Updates: {msg}"));
}
fn size(path: impl AsRef<Path>) -> u64 {
    fs::metadata(path).map_or(0, |f| f.len())
}
fn binary() -> String {
    env_or("PROKOP_BIN", "/usr/bin/prokop")
}
fn marker() -> String {
    env_or(
        "PROKOP_MANAGED_UPGRADE_SING_BOX_MARKER",
        "/tmp/prokop-managed-upgrade-sing-box",
    )
}
fn clear() {
    for path in [
        &latest_cache(),
        "/tmp/prokop/system-info.json",
        &runtime_file("PROKOP_SYSTEM_INFO_CACHE_FILE", "system-info.json"),
    ] {
        remove_file(path);
    }
}
fn valid_tag(tag: &str) -> bool {
    let after = tag.strip_prefix('v').unwrap_or(tag);
    tag.len() <= 100
        && after.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && after
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}
fn retry<T>(name: &str, mut op: impl FnMut() -> Option<T>) -> Option<T> {
    for n in 1..=3 {
        if let Some(v) = op() {
            return Some(v);
        }
        warn(&format!("{name} failed ({n}/3)"));
        if n < 3 {
            quiet("sleep", &["2"]);
        }
    }
    None
}

#[derive(Default)]
struct Report {
    current: String,
    latest: String,
    page: String,
    changed: bool,
    status: String,
    reason: String,
    applied: Option<bool>,
}
impl Report {
    fn changed(&mut self, msg: impl Into<String>) -> Outcome {
        self.changed = true;
        Ok(msg.into())
    }
    fn versions(&mut self, current: &str, latest: &str, page: &str) {
        self.current = current.into();
        self.latest = latest.into();
        self.page = page.into();
    }
    fn compare(&mut self, name: &str, order: Ordering) -> Outcome {
        let status = match order {
            Ordering::Less => "outdated",
            Ordering::Equal => "latest",
            Ordering::Greater => "dev",
        };
        let (message, line) = release::check_row(name, &self.current, &self.latest, status)
            .ok_or("Failed to compare versions")?;
        self.status = status.into();
        info(&line);
        Ok(message.into())
    }
}
struct Action<'a> {
    router: &'a Router,
    name: &'a str,
    op: &'a str,
    version: &'a str,
    tag: String,
    constants: Value,
    lock: String,
    dir: String,
    progress: progress::Progress,
    apk: bool,
    offline: bool,
    report: Report,
    running: bool,
    stopped: bool,
    upgrading: bool,
    refused: bool,
    marked: bool,
    last: String,
}
impl Drop for Action<'_> {
    fn drop(&mut self) {
        self.clear_marker();
        if !self.dir.is_empty() {
            remove_tree(&self.dir);
        }
        if !self.lock.is_empty() {
            lock::release(&self.lock, &my_pid());
        }
    }
}

impl<'a> Action<'a> {
    fn new(router: &'a Router, args: &[&'a str]) -> Self {
        let name = updates::normalize(field_or(args, 1, "unknown"));
        let op = field_or(args, 2, "unknown");
        Self {
            router,
            name,
            op,
            version: arg(args, 3),
            tag: String::new(),
            constants: router.data("constants", json!({})).unwrap_or_default(),
            lock: String::new(),
            dir: String::new(),
            progress: progress::Progress::default(),
            apk: which("apk").is_some(),
            offline: false,
            report: Report::default(),
            running: false,
            stopped: false,
            upgrading: false,
            refused: false,
            marked: false,
            last: String::new(),
        }
    }
    fn tmp(&mut self) -> Outcome<()> {
        if !self.dir.is_empty() {
            return Ok(());
        }
        let parent = env::temp_dir();
        // Only reap abandoned work under the matching prefix. A second
        // process listing releases does not own a running installer's lock.
        if !self.lock.is_empty() {
            for (prefix, key, default, tree) in [
                ("prokop-updates.", "UPDATES_TMP_STALE_TTL_MINUTES", 30, true),
                (
                    "prokop-updates-command.",
                    "UPDATES_TMP_FILE_STALE_TTL_MINUTES",
                    10,
                    false,
                ),
                (
                    "prokop-updates-http.",
                    "UPDATES_TMP_FILE_STALE_TTL_MINUTES",
                    10,
                    false,
                ),
            ] {
                let ttl = number_env(key, default).saturating_mul(60);
                for path in children_with_prefix(&parent.join(prefix), "") {
                    let Ok(meta) = fs::symlink_metadata(&path) else {
                        continue;
                    };
                    let old = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|t| t.as_secs() > ttl);
                    if old && tree && meta.is_dir() {
                        remove_tree(path);
                    } else if old && !tree && meta.is_file() {
                        remove_file(path);
                    }
                }
            }
        }
        let template = parent.join("prokop-updates.XXXXXX");
        let raw = output("mktemp", &["-d", &template.to_string_lossy()]);
        let path = Path::new(raw.trim());
        if path.parent() != Some(parent.as_path())
            || !path
                .file_name()
                .is_some_and(|v| v.to_string_lossy().starts_with("prokop-updates."))
            || !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
        {
            return Err("Failed to create temporary directory".into());
        }
        self.dir = path.to_string_lossy().into_owned();
        Ok(())
    }
    fn path(&self, name: &str) -> String {
        format!("{}/{name}", self.dir)
    }
    fn file(&self, name: &str) -> String {
        self.path(&format!("{name}.{}", stamp()))
    }
    fn cmd(&self, module: &str, args: &[&str]) -> Command {
        self.router.module(module, args)
    }
    fn has(&self, module: &str) -> bool {
        self.router.has_module(module)
    }
    fn out(&self, module: &str, args: &[&str]) -> String {
        capture(&mut self.cmd(module, args))
            .unwrap_or_default()
            .trim()
            .into()
    }
    fn ok(&self, module: &str, args: &[&str]) -> bool {
        silent(&mut self.cmd(module, args))
    }
    fn stage(&self, id: &str) {
        self.progress.stage(id);
    }
    fn status(&mut self, label: &str, cmd: &mut Command) -> u8 {
        info(label);
        let output = Temp(self.file("command"));
        let code = redirected(cmd.stdin(Stdio::null()), &output.0).unwrap_or(1);
        self.last = read(&output.0);
        for line in self.last.lines().filter(|v| !v.trim().is_empty()) {
            info(line);
        }
        if code != 0 {
            warn(&format!("{label} failed with exit code {code}"));
        }
        code
    }
    fn logged(&mut self, label: &str, cmd: &mut Command) -> bool {
        self.status(label, cmd) == 0
    }
    fn compare(&self, l: &str, r: &str) -> Outcome<Ordering> {
        if l.is_empty() || r.is_empty() {
            return Err("Failed to compare versions".into());
        }
        if l == r {
            return Ok(Ordering::Equal);
        }
        let ord = |s: &str| match s {
            ">" => Some(Ordering::Greater),
            "<" => Some(Ordering::Less),
            "=" => Some(Ordering::Equal),
            _ => None,
        };
        if self.apk {
            if let Some(o) = ord(output("apk", &["version", "-t", l, r]).trim()) {
                return Ok(o);
            }
        }
        if which("opkg").is_some() {
            for sign in [">", "<", "="] {
                if quiet("opkg", &["compare-versions", l, sign, r]) {
                    return ord(sign).ok_or_else(|| "Failed to compare versions".into());
                }
            }
        }
        Ok(crate::router::core::version_compare(l, r))
    }
    fn checked(&mut self, current: &str, latest: &str) -> Outcome {
        let order = self.compare(current, latest)?;
        self.report.compare(self.name, order)
    }
    fn invalid(&mut self) -> Outcome {
        self.report.reason = "invalid_input".into();
        Err("Unknown component action".into())
    }
    fn execute(&mut self) -> Outcome {
        if self.name == "sing_box" {
            match self.op {
                "install_version" => {
                    if !valid_tag(self.version) {
                        return Err("Invalid core release tag".into());
                    }
                    self.tag = self.version.into();
                }
                "install" | "check_update" => {
                    self.tag = self
                        .router
                        .settings()
                        .unwrap_or_default()
                        .s("sing_box_pinned_version");
                    if !self.tag.is_empty() && !valid_tag(&self.tag) {
                        return Err("Invalid pinned core release tag".into());
                    }
                }
                _ => (),
            }
        }
        let _ = fs::create_dir_all(state_dir());
        let dir = runtime_file("UPDATES_LOCK_DIR", "component-action.lock");
        if !lock::acquire(&dir, &my_pid()) {
            self.report.reason = "busy".into();
            return Err("Another component action is already running".into());
        }
        self.lock = dir;
        self.tmp()?;
        let catalog = self
            .router
            .data("catalog", json!({}))
            .map_err(|_| "Cannot load the component catalog")?;
        if !catalog.items(self.name).iter().any(|v| v == self.op) {
            return self.invalid();
        }
        self.running = self.running_now();
        if self.name == "prokop"
            && self.op == "install"
            && exists(upgrade::recovery().join("pending"))
        {
            self.upgrading = true;
            self.progress.begin(self.name, self.op, "rollback");
            self.recover_set()?;
            self.report.current =
                bundle::Version::from_installed(&self.installed_version("prokop"), self.ext())
                    .unwrap_or_default();
            self.report.status = "recovered".into();
            return Ok("Prokop package-set recovery completed; no new update was attempted, and a fresh invocation is required".into());
        }
        if self.op != "check_update" {
            let first = match self.op {
                "remove" => "remove",
                "start" => "start",
                "enable" | "disable" | "restore" | "apply_settings" => "apply",
                _ => "resolve",
            };
            self.progress.begin(self.name, self.op, first);
        }
        match (self.name, self.op) {
            ("prokop", "check_update") => self.check_prokop(),
            ("prokop", "install") => self.install_prokop(),
            ("sing_box", _) => self.sing_box(),
            ("zapret" | "zapret2" | "byedpi", "remove") => self.remove_optional(),
            ("zapret" | "zapret2" | "byedpi", _) => self.install_optional(),
            ("zapret_manager", "remove") => self.remove_manager(),
            ("zapret_manager", "install") => self.install_manager(),
            ("packet_steering", _) => self.packet_steering(),
            ("direct_proxy", _) => self.direct_proxy(),
            ("torrserver_direct", _) => self.torr_direct(),
            ("torrserver", "start") => self.torr_start(),
            ("torrserver", "apply_settings") => self.torr_apply(),
            ("torrserver", "remove") => self.torr_remove(),
            ("torrserver", _) => self.torr_install(),
            _ => self.invalid(),
        }
    }
    fn run(&mut self) -> u8 {
        let result = self.execute();
        let success = result.is_ok();
        let message = match result {
            Ok(msg) => msg,
            Err(msg) => {
                error(&msg);
                if self.running && (self.upgrading || self.stopped) {
                    self.stage("rollback");
                    self.restart_failed();
                }
                msg
            }
        };
        self.progress.finish(success);
        let r = &self.report;
        let mut reply = json!({"success":success,"kind":"component","component":self.name,"action":self.op,
            "message":message,"current_version":r.current,"latest_version":r.latest,
            "changed":i32::from(success&&r.changed),"status":r.status,"release_url":r.page});
        if !success {
            reply["reason"] = if r.reason.is_empty() {
                "failure"
            } else {
                &r.reason
            }
            .into();
        }
        if let Some(v) = r.applied {
            reply["settings_applied"] = i32::from(v).into();
        }
        println!("{}", json_text(&reply));
        u8::from(!success)
    }
}

pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let (mode, a, b, c) = (arg(args, 0), arg(args, 1), arg(args, 2), arg(args, 3));
    let mut job = Action::new(router, args);
    match mode {
        "component-action" => return Ok(job.run()),
        #[cfg(feature = "test-fixtures")]
        "test-restart" => return job.test_restart(a, b),
        #[cfg(feature = "test-fixtures")]
        "fetch-extended" => {
            job.apk = b == "apk";
            println!("{}", job.test_extended(a == "compressed", c)?);
        }
        #[cfg(feature = "test-fixtures")]
        "manager-present" => require(manager_installed())?,
        "available-kib-fixture" => println!(
            "{}",
            download::available(a).map_or_else(|| "-1".into(), |n| n.to_string())
        ),
        "install-managed-sing-box-service-fixture" => singbox::service::install(router)?,
        "prokop-package-set-space-error-fixture" => {
            let mut parts = args[1..].splitn(2, |s| *s == "--");
            println!(
                "{}",
                upgrade::space_error(
                    parts.next().unwrap_or_default(),
                    parts.next().unwrap_or_default()
                )
            );
        }
        "pkg-prokop-set-command-fixture" => {
            let cmd = job.set_cmd(&[a], b == "1", c == "1");
            let words = std::iter::once(cmd.get_program())
                .chain(cmd.get_args())
                .map(|v| quoted(&v.to_string_lossy()))
                .collect::<Vec<_>>();
            println!("{} </dev/null", words.join(" "));
        }
        "pkg-set-extension-fixture" => println!("{}", job.ext()),
        "prokop-release-catalog-fixture" => println!(
            "{}",
            json_text(&Value::Array(job.parse_catalog(&read_json(a), b)))
        ),
        "reconcile-zapret-manager-launchers" => require(job.reconcile())?,
        "core-releases"
        | "prokop-releases"
        | "latest-prokop-release-json"
        | "latest-prokop-version"
        | "prokop-release-metadata" => {
            job.tmp().map_err(|_| failed())?;
            if mode == "core-releases" {
                println!("{}", json_text(&job.core_releases()))
            } else if mode == "prokop-releases" {
                return Ok(job.releases());
            } else {
                let raw = job.latest_json();
                let doc = serde_json::from_str::<Value>(&raw).unwrap_or_default();
                let (tag, url) = (doc.s("tag_name"), doc.s("html_url"));
                match mode {
                    "latest-prokop-release-json" => print!("{raw}"),
                    "latest-prokop-version" => println!("{tag}"),
                    _ if !tag.is_empty() && release::field(&tag) && release::field(&url) => {
                        println!("{tag}\t{url}")
                    }
                    _ => println!(),
                }
            }
        }
        _ => return Ok(1),
    }
    Ok(0)
}

#[cfg(feature = "test-fixtures")]
pub(in crate::router) fn check_list_update(router: &Router, apk: bool) -> Result<u8> {
    let mut action = Action::new(router, &[]);
    action.apk = apk;
    action.tmp().map_err(|_| failed())?;
    require(action.update_packages("refresh"))?;
    Ok(0)
}

#[cfg(feature = "test-fixtures")]
impl Action<'_> {
    fn test_restart(&mut self, scenario: &str, mode: &str) -> Result<u8> {
        self.tmp().map_err(|_| failed())?;
        self.running = self.running_now();
        let yes = |b| if b { "yes" } else { "no" };
        match scenario {
            "restart" => println!("restarted={}", yes(self.restart())),
            "failed-upgrade" | "restore-service" => {
                self.stop_for_upgrade().map_err(|m| Failure(1, m))?;
                if scenario == "restore-service" {
                    println!("restored={}", yes(self.test_restore_service()));
                } else {
                    self.restart_failed();
                }
            }
            "failed-sing-box" | "failed-sing-box-start" | "sing-box-stray" => {
                self.stop_core().map_err(|m| Failure(1, m))?;
                let root = env::var_os("TEST_WORK").ok_or_else(failed)?;
                let file = |name: &str| Path::new(&root).join(name);
                if scenario == "failed-sing-box" {
                    fs::write(file("start.status"), "1\n")?;
                    fs::write(file("stop.status"), "1\n")?;
                } else if scenario == "sing-box-stray" {
                    fs::write(file("stray"), "")?;
                }
                if mode == "successful" {
                    println!("restarted={}", yes(self.restart()));
                } else {
                    self.restart_failed();
                }
            }
            _ => return Err(failed()),
        }
        Ok(0)
    }
}
