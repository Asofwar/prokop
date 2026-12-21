//! OS boundary for OpenWrt. Pass argv directly, including empty arguments.
//! Never feed UCI values or a route list to a command interpreter.
use super::*;

pub(super) fn command(program: &str, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    command.args(args);
    command
}

pub(super) fn execute(command: &mut Command) -> u8 {
    command.status().ok().and_then(|s| s.code()).unwrap_or(1) as u8
}

pub(super) fn run(program: &str, args: &[&str]) -> bool {
    execute(&mut command(program, args)) == 0
}
pub(super) fn quiet(program: &str, args: &[&str]) -> bool {
    execute(
        command(program, args)
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    ) == 0
}
pub(super) fn capture(command: &mut Command) -> Option<String> {
    let result = command.output().ok()?;
    if !result.status.success() {
        return None;
    }
    String::from_utf8(result.stdout).ok()
}

pub(super) fn output(program: &str, args: &[&str]) -> String {
    capture(&mut command(program, args)).unwrap_or_default()
}
pub(super) fn log(level: &str, message: &str) {
    run(
        "logger",
        &[
            "-t",
            &env_or("PROKOP_SERVICE_NAME", "prokop"),
            &format!("[{level}] {message}"),
        ],
    );
}
pub(super) fn num(s: &str) -> Option<u32> {
    let s = s.trim();
    if let Some(n) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(n, 16).ok()
    } else {
        s.parse().ok()
    }
}
pub(super) fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).unwrap_or_default()
}
pub(super) fn state_dir() -> PathBuf {
    env_or("PROKOP_RUNTIME_STATE_DIR", "/var/run/prokop").into()
}
pub(super) fn checked_file(path: impl AsRef<Path>, data: impl AsRef<[u8]>) -> io::Result<()> {
    let path = path.as_ref();
    let bytes = data.as_ref();
    fs::write(path, bytes)?;
    let meta = fs::metadata(path)?;
    if meta.is_file() && meta.len() != bytes.len() as u64 {
        return Err(io::Error::other("incomplete write"));
    }
    Ok(())
}

// Preserve an administrator's symlink and mode; a dangling symlink is an
// error. Flush before rename. After the swap, the committed file is live
// even if the second flush fails, so the caller must not replay the write.
pub(super) fn durable(
    path: impl AsRef<Path>,
    data: impl AsRef<[u8]>,
    new_mode: u32,
) -> io::Result<()> {
    flush_as(path.as_ref(), data.as_ref(), new_mode, false)
}
pub(super) fn flush_as(path: &Path, data: &[u8], new_mode: u32, visible: bool) -> io::Result<()> {
    let (target, mode) = match fs::symlink_metadata(path) {
        Ok(_) => (
            path.canonicalize()?,
            fs::metadata(path)?.permissions().mode() & 0o7777,
        ),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (path.to_path_buf(), new_mode),
        Err(e) => return Err(e),
    };
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::other("bad destination"))?;
    let tmp = if visible {
        format!("{name}.tmp.{}", std::process::id())
    } else {
        format!(".{name}.prokop-{}", std::process::id())
    };
    publish(&target, &target.with_file_name(tmp), data, mode, true)
}

pub(super) fn failed() -> Failure {
    Failure(1, String::new())
}
pub(super) fn require(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(failed())
    }
}
pub(super) fn field_or<'a>(args: &[&'a str], i: usize, default: &'a str) -> &'a str {
    args.get(i)
        .copied()
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
}
pub(super) fn hash_file(path: &str) -> Option<String> {
    let out = output("md5sum", &[path]);
    let hash = out.trim().get(..32)?;
    hash.bytes()
        .all(|c| c.is_ascii_hexdigit())
        .then(|| hash.to_owned())
}
pub(super) fn digest(program: &str, data: &str, len: usize) -> Result<String> {
    let mut child = Command::new(program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let sent = child
        .stdin
        .take()
        .ok_or_else(failed)?
        .write_all(data.as_bytes());
    let result = child.wait_with_output()?;
    sent?;
    let hash = String::from_utf8_lossy(&result.stdout);
    let hash = hash.split_whitespace().next().ok_or_else(failed)?;
    require(
        result.status.success() && hash.len() == len && hash.bytes().all(|v| v.is_ascii_hexdigit()),
    )?;
    Ok(hash.into())
}

pub(super) fn hash_data(data: &str) -> Result<String> {
    let file = output("mktemp", &[]);
    let path = file.trim();
    require(!path.is_empty())?;
    let result = checked_file(path, data).ok().and_then(|_| hash_file(path));
    let _ = fs::remove_file(path);
    result.ok_or_else(failed)
}

pub(super) fn exists(p: impl AsRef<Path>) -> bool {
    p.as_ref().exists()
}
pub(super) fn executable(p: impl AsRef<Path>) -> bool {
    fs::metadata(p).is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
}
pub(super) fn which(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        return executable(name).then(|| name.into());
    }
    env::split_paths(&env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| executable(p))
}
pub(super) fn remove_file(path: impl AsRef<Path>) {
    let _ = fs::remove_file(path);
}
pub(super) fn remove_tree(path: impl AsRef<Path>) -> bool {
    let path = path.as_ref();
    if path.as_os_str().is_empty() {
        return true;
    }
    if path.file_name().is_none()
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return false;
    }
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_dir() => fs::remove_dir_all(path).is_ok(),
        Ok(_) => fs::remove_file(path).is_ok(),
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}
pub(super) fn head(file: impl AsRef<Path>) -> String {
    read(file)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned()
}
pub(super) fn live(cmd: &mut Command) -> bool {
    execute(cmd) == 0
}
pub(super) fn silent(cmd: &mut Command) -> bool {
    live(cmd.stdout(Stdio::null()).stderr(Stdio::null()))
}

pub(super) struct Temp(pub String);
impl Temp {
    pub fn new() -> Result<Self> {
        let path = output("mktemp", &[]).trim().to_owned();
        require(!path.is_empty())?;
        Ok(Self(path))
    }
    pub fn keep(mut self) -> String {
        std::mem::take(&mut self.0)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            remove_file(&self.0);
        }
    }
}

// Preserve the order of stderr/stdout. The last non-blank diagnostic of
// sing-box or a generator is the message displayed by LuCI on a failure.
pub(super) fn redirected(cmd: &mut Command, path: &str) -> Result<u8> {
    let file = OpenOptions::new()
        .write(true)
        .truncate(true)
        .create(true)
        .mode(0o600)
        .open(path)?;
    Ok(execute(cmd.stdout(file.try_clone()?).stderr(file)))
}
pub(super) fn combined(cmd: &mut Command) -> Result<(u8, String)> {
    let out = Temp::new()?;
    let status = redirected(cmd, &out.0)?;
    Ok((status, read(&out.0)))
}

impl Router {
    pub fn modules(&self) -> PathBuf {
        env::var_os("PROKOP_LIB")
            .filter(|v| !v.is_empty())
            .map_or_else(|| self.lib.clone(), PathBuf::from)
    }
    pub fn module(&self, name: &str, args: &[&str]) -> Command {
        let root = self.modules();
        let module = name;
        #[cfg(feature = "test-fixtures")]
        if let Some(driver) = env::var_os("PROKOP_TEST_DRIVER").filter(|s| !s.is_empty()) {
            let mut cmd = Command::new(driver);
            cmd.args(["router-v1", module]).arg(&root).args(args);
            return cmd;
        }
        // After a package switch /proc/self/exe points to the unlinked
        // inode. New operations must use the installed version.
        let executable =
            env::current_exe().unwrap_or_else(|_| PathBuf::from("/usr/libexec/prokop-core"));
        let mut cmd = Command::new(
            executable
                .to_str()
                .and_then(|s| s.strip_suffix(" (deleted)"))
                .map(Path::new)
                .unwrap_or(&executable),
        );
        cmd.args(["router-v1", module]).arg(&root).args(args);
        cmd
    }
    // Only the host fixture build can replace a peer. Keep this boundary
    // out of production, including when PROKOP_LIB points at another root.
    pub fn fixture(&self, name: &str, args: &[&str]) -> Option<Command> {
        #[cfg(feature = "test-fixtures")]
        if env::var_os("PROKOP_TEST_DRIVER").is_some_and(|v| !v.is_empty())
            || env::var_os("PROKOP_TEST_MODULES").is_some_and(|dir| {
                Path::new(&dir).is_absolute() && Path::new(&dir).join(name).is_file()
            })
        {
            return Some(self.module(name, args));
        }
        let _ = (name, args);
        None
    }
    // Use only for synchronous operations that share the caller's environment,
    // lock ownership and standard streams. Other workers need a process.
    pub fn invoke(&self, name: &str, args: &[&str]) -> u8 {
        if let Some(mut cmd) = self.fixture(name, args) {
            return execute(&mut cmd);
        }
        report(self.operation(name, args))
    }
    // Status-only handlers never print a payload.
    pub fn check(&self, name: &str, args: &[&str]) -> bool {
        if let Some(mut cmd) = self.fixture(name, args) {
            return silent(&mut cmd);
        }
        matches!(self.operation(name, args), Ok(0))
    }
    // String-valued peers expose their typed reader to other modules.
    // Only the host suite needs a process to supply replacement output.
    pub fn text(&self, name: &str, args: &[&str], read: impl FnOnce() -> String) -> String {
        self.fixture(name, args).map_or_else(read, |mut cmd| {
            capture(&mut cmd)
                .unwrap_or_default()
                .trim_end_matches(['\r', '\n'])
                .to_owned()
        })
    }
    pub fn query(&self, name: &str, args: &[&str], read: impl FnOnce() -> Value) -> Value {
        self.fixture(name, args).map_or_else(read, |mut cmd| {
            capture(&mut cmd)
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default()
        })
    }
    pub fn settings(&self) -> Result<Value> {
        Ok(self.cursor()?.section(&uci::package(), "settings"))
    }
}

pub(super) fn fatal(message: &str) -> Failure {
    log("fatal", message);
    failed()
}
pub(super) fn runtime_config() -> String {
    env_or(
        "PROKOP_SING_BOX_RUNTIME_CONFIG",
        &state_dir().join("sing-box-runtime.json").to_string_lossy(),
    )
}

pub(super) fn named_replace(
    path: &str,
    suffix: &str,
    data: &[u8],
    mode: u32,
    flush: bool,
) -> io::Result<()> {
    let supplied = Path::new(path);
    let target = match fs::symlink_metadata(supplied) {
        Ok(_) => supplied.canonicalize()?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => supplied.to_path_buf(),
        Err(e) => return Err(e),
    };
    let temp = target.with_file_name(format!(
        "{}{suffix}",
        supplied.file_name().unwrap_or_default().to_string_lossy()
    ));
    publish(&target, &temp, data, mode, flush)
}

pub(super) fn reap_files(base: &Path, suffix: &str, tree: bool) {
    let Some(dir) = base.parent() else {
        return;
    };
    let prefix = format!(
        "{}{suffix}",
        base.file_name().unwrap_or_default().to_string_lossy()
    );
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|s| s.strip_prefix(&prefix))
            .and_then(|v| v.parse::<u32>().ok())
        else {
            continue;
        };
        if !exists(format!("/proc/{pid}")) {
            if tree {
                remove_tree(entry.path());
            } else {
                remove_file(entry.path());
            }
        }
    }
}

pub(super) fn bit(value: bool) -> &'static str {
    if value {
        "1"
    } else {
        "0"
    }
}
pub(super) fn log_lines(s: &str, level: &str, prefix: &str) {
    for line in s.lines().filter(|line| !line.trim().is_empty()) {
        log(level, &format!("{prefix}{line}"));
    }
}

pub(super) fn decimal(s: &str) -> Option<u64> {
    if s.bytes().all(|c| c.is_ascii_digit()) {
        s.parse().ok()
    } else {
        None
    }
}
pub(super) fn now() -> std::time::Duration {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
}
// Tests supply a virtual clock as a PATH override. The router never
// forks a process just to delay a retry.
pub(super) fn sleep_seconds(seconds: u64) {
    #[cfg(feature = "test-fixtures")]
    if which("sleep").is_some_and(|p| !matches!(p.to_str(), Some("/bin/sleep" | "/usr/bin/sleep")))
    {
        quiet("sleep", &[&seconds.to_string()]);
        return;
    }
    std::thread::sleep(std::time::Duration::from_secs(seconds));
}
pub(super) fn pause() {
    sleep_seconds(1);
}
pub(super) fn stop_file() -> String {
    env_or(
        "PROKOP_STOP_REQUESTED_FILE",
        &state_dir().join("stop.requested").to_string_lossy(),
    )
}
pub(super) fn stop_requested() -> bool {
    exists(stop_file())
}
pub(super) fn input() -> String {
    use io::Read;
    let mut body = String::new();
    let _ = io::stdin().read_to_string(&mut body);
    body
}
pub(super) fn input_json() -> Value {
    serde_json::from_str(&input()).unwrap_or_default()
}

// rc.common holds the service flock on descriptor 1000. Only the parent
// keeps it while a new init script (which also needs the lock) starts.
pub(super) fn detached(program: &str, args: &[&str]) -> Command {
    let mut cmd = command(program, args);
    detach(&mut cmd);
    cmd
}
pub(super) fn detach(cmd: &mut Command) {
    prokop_process::release_service_lock(cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
}
pub(super) fn start_detached(program: &str, args: &[&str]) -> bool {
    detached(program, args).spawn().is_ok()
}

pub(super) fn children_with_prefix(base: &Path, suffix: &str) -> impl Iterator<Item = PathBuf> {
    let parent = base
        .parent()
        .filter(|s| !s.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let prefix = format!(
        "{}{suffix}",
        base.file_name().unwrap_or_default().to_string_lossy()
    );
    fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .filter(move |e| e.file_name().to_string_lossy().starts_with(&prefix))
        .map(|e| e.path())
}

pub(super) fn listed_table(name: &str) -> bool {
    let line = format!("table inet {name}");
    output("nft", &["list", "tables"])
        .lines()
        .any(|s| s.trim() == line)
}
pub(super) fn runtime_file(key: &str, name: &str) -> String {
    env_or(key, &state_dir().join(name).to_string_lossy())
}
pub(super) fn number_env(key: &str, default: u64) -> u64 {
    decimal(&env_or(key, "")).unwrap_or(default)
}
pub(super) fn my_pid() -> String {
    std::process::id().to_string()
}
pub(super) fn stamp() -> String {
    let t = now();
    format!("{}.{:09}.{}", t.as_secs(), t.subsec_nanos(), my_pid())
}
pub(super) fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}
pub(super) fn service_init() -> String {
    env_or("PROKOP_SERVICE_INIT", "/etc/init.d/prokop")
}
pub(super) fn reload_dir() -> String {
    env_or("PROKOP_RELOAD_LOCK_DIR", "/var/run/prokop.reload.lock")
}
pub(super) fn latest_cache() -> String {
    env_or(
        "PROKOP_LATEST_VERSION_CACHE_FILE",
        "/tmp/prokop.latest-version.cache",
    )
}
pub(super) fn package_config(package: &str) -> String {
    Path::new(&env_or("PROKOP_UCI_CONFIG_DIR", "/etc/config"))
        .join(package)
        .to_string_lossy()
        .into_owned()
}
pub(super) fn config_file() -> String {
    env_or("PROKOP_CONFIG_FILE", &package_config(&uci::package()))
}
pub(super) fn installer() -> String {
    let tag = env!("CARGO_PKG_VERSION");
    let base = env_or("PROKOP_RELEASE_BASE_URL", "");
    let url = if base.starts_with("https://") {
        format!("{}/releases/{tag}/install.sh", base.trim_end_matches('/'))
    } else {
        format!("https://github.com/Asofwar/prokop/releases/download/{tag}/install.sh")
    };
    format!("wget -qO- {} | sh", quoted(&url))
}
pub(super) use updates::list_running;

pub(super) fn spawn_background(cmd: &Command) -> bool {
    let Some(program) = cmd.get_program().to_str() else {
        return false;
    };
    let mut bg = detached(program, &[]);
    bg.args(cmd.get_args());
    for (k, v) in cmd.get_envs() {
        if let Some(v) = v {
            bg.env(k, v);
        } else {
            bg.env_remove(k);
        }
    }
    bg.spawn().is_ok()
}

pub(super) fn uptime() -> u64 {
    static START: std::sync::OnceLock<(u64, std::time::Instant)> = std::sync::OnceLock::new();
    let (base, clock) = START.get_or_init(|| {
        let start = process::ticks(&my_pid())
            .and_then(|s| decimal(&s))
            .unwrap_or_default();
        (start, std::time::Instant::now())
    });
    (base + clock.elapsed().as_millis() as u64 / 10) / 100
}
pub(super) fn section_caches() -> impl Iterator<Item = Value> {
    fs::read_dir(runtime_file("PROKOP_SECTION_CACHE_DIR", "section-cache"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.path().extension().is_some_and(|ext| ext == "json")
                && e.file_type().is_ok_and(|t| t.is_file())
        })
        .map(|e| read_json(e.path()))
}
pub(super) fn clash(router: &Router, args: &[&str]) -> Option<Value> {
    if let Some(mut cmd) = router.fixture("diagnostics/runtime", &["clash-api"]) {
        let raw = capture(cmd.args(args))?;
        return Some(serde_json::from_str(&raw).unwrap_or_default());
    }
    diagnostics::clash_query(router, args).ok()
}

/// Acquire a non-blocking exclusive advisory lock.
/// The open descriptor owns the lock until the Rust guard is dropped.
pub(super) fn file_lock(path: &Path, wait_ms: u64) -> io::Result<Option<fs::File>> {
    use std::time::{Duration, Instant};
    if fs::symlink_metadata(path).is_ok_and(|s| !s.is_file()) {
        return Err(io::Error::other("invalid lock file"));
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock)
                if start.elapsed() < Duration::from_millis(wait_ms) =>
            {
                std::thread::sleep(Duration::from_millis(100))
            }
            Err(fs::TryLockError::WouldBlock) => return Ok(None),
            Err(fs::TryLockError::Error(e)) => return Err(e),
        }
    }
}
pub(super) fn bounded_json(path: impl AsRef<Path>, limit: u64) -> Value {
    use io::Read;
    let path = path.as_ref();
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() <= limit) {
        return Value::Null;
    }
    fs::File::open(path)
        .ok()
        .and_then(|f| serde_json::from_reader(io::BufReader::new(f.take(limit))).ok())
        .unwrap_or_default()
}
pub(super) fn prokop_bin() -> String {
    env_or("PROKOP_BIN", "/usr/bin/prokop")
}

pub(super) fn sha256(file: &str) -> String {
    let raw = output("sha256sum", &[file]);
    raw.split_ascii_whitespace()
        .next()
        .filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// A directory created by this invocation. Never reuse a pre-existing
/// path, even if its name looks like one of our earlier jobs.
pub(super) struct TempDir(pub PathBuf);
impl TempDir {
    pub fn new(prefix: &str) -> Result<Self> {
        let name = output("mktemp", &["-d", &format!("{prefix}.XXXXXX")]);
        let path = name.trim_end();
        require(
            path.strip_prefix(prefix)
                .and_then(|p| p.strip_prefix('.'))
                .is_some_and(|suffix| {
                    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
                }),
        )?;
        require(fs::symlink_metadata(path)?.is_dir())?;
        Ok(Self(path.into()))
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

pub(super) fn internal_change() {
    let guard = env_or(
        "PROKOP_INTERNAL_CONFIG_TRIGGER_GUARD",
        "/var/run/prokop.internal-config-change",
    );
    if let Some(hash) = hash_file(&config_file()) {
        let data = format!("{}\n{hash}\n", now().as_secs());
        let _ = replace(Path::new(&guard), data.as_bytes(), 0o600);
    } else {
        remove_file(guard)
    }
}
pub(super) fn new_secret() -> Result<String> {
    use std::io::Read;
    let mut bytes = [0; 32];
    fs::File::open(env_or("PROKOP_SECRET_RANDOM_SOURCE", "/dev/urandom"))?
        .read_exact(&mut bytes)?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(token)
}

#[test]
fn durable_changes_follow_symlinks_and_preserve_the_target_mode() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = env::temp_dir().join(format!(
        "prokop-flush-{}-{}",
        std::process::id(),
        now().as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let link = dir.join("link");
    let target = dir.join("target");
    symlink("target", &link).unwrap();
    assert!(durable(&link, "new", 0o600).is_err());
    assert!(link.is_symlink());
    durable(&target, "old", 0o640).unwrap();
    durable(&link, "new", 0o600).unwrap();
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("target"));
    assert_eq!(fs::read_to_string(&target).unwrap(), "new");
    assert_eq!(
        fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o640
    );
    fs::remove_file(link).unwrap();
    fs::remove_file(target).unwrap();
    fs::remove_dir(dir).unwrap();
}
