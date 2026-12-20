//! PID files also carry /proc start ticks. Never signal a process merely
//! because the kernel reused a PID. Recheck identity immediately before kill.
use super::*;

pub(super) fn valid_pid(s: &str) -> bool {
    !s.starts_with('0')
        && s.bytes().all(|b| b.is_ascii_digit())
        && s.parse::<u32>().is_ok_and(|n| n > 0)
}
pub(super) fn stat_field(pid: &str, n: usize) -> Option<String> {
    if !valid_pid(pid) {
        return None;
    }
    let data = read(format!("/proc/{pid}/stat"));
    let tail = data.rsplit_once(") ")?.1;
    Some(tail.split_ascii_whitespace().nth(n)?.to_owned())
}
pub(super) fn ticks(pid: &str) -> Option<String> {
    stat_field(pid, 19).filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
}
pub(super) fn argv(pid: &str) -> Vec<String> {
    if !valid_pid(pid) {
        return vec![];
    }
    read(format!("/proc/{pid}/cmdline"))
        .split_terminator('\0')
        .map(str::to_owned)
        .collect()
}
pub(super) fn executable(pid: &str) -> String {
    if !valid_pid(pid) {
        return String::new();
    }
    fs::read_link(format!("/proc/{pid}/exe"))
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
pub(super) fn base(s: &str) -> &str {
    s.rsplit('/').next().unwrap_or_default()
}

#[derive(Clone)]
pub(super) struct Identity {
    pub pid: String,
    pub ticks: String,
}
impl Identity {
    pub fn load(path: impl AsRef<Path>) -> Option<Self> {
        let text = read(path);
        let mut fields = text.trim().lines();
        let pid = fields.next()?.trim();
        let tick = fields.next().map(str::trim);
        if !valid_pid(pid)
            || fields.next().is_some()
            || tick.is_some_and(|v| v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        Some(Self {
            pid: pid.into(),
            ticks: tick.unwrap_or_default().into(),
        })
    }
    pub fn record(path: impl AsRef<Path>, pid: u32) -> Result<Self> {
        let pid = pid.to_string();
        let ticks = ticks(&pid).ok_or_else(failed)?;
        replace(path.as_ref(), format!("{pid}\n{ticks}\n").as_bytes(), 0o600)?;
        Ok(Self { pid, ticks })
    }
    pub fn matches(&self, exe: &str, expected: &[&str], exact: bool, strict: bool) -> bool {
        if strict && self.ticks.is_empty() {
            return false;
        }
        let Some(current) = ticks(&self.pid) else {
            return false;
        };
        if !self.ticks.is_empty() && self.ticks != current {
            return false;
        }
        let file = executable(&self.pid);
        let name = if self.ticks.is_empty() {
            base(&file)
        } else {
            base(&file).trim_end_matches(" (deleted)")
        };
        if name != base(exe) {
            return false;
        }
        let args = argv(&self.pid);
        if args.is_empty() || expected.is_empty() || base(&args[0]) != base(expected[0]) {
            return false;
        }
        let mut got = args[1..].iter().flat_map(|v| v.split(','));
        for word in expected[1..].iter().flat_map(|v| v.split(',')) {
            if got.next() != Some(word) {
                return false;
            }
        }
        (!exact || got.next().is_none()) && ticks(&self.pid).as_deref() == Some(&current)
    }
    // Match only the configured module, interpreter and library roots.
    // An explicit -L overlay survives resolution of a symlinked CLI.
    pub fn module(
        &self,
        router: &Router,
        module: &str,
        source: &str,
        action: &str,
        exact: bool,
        stop: bool,
    ) -> bool {
        let lib = router.modules();
        let root = lib.to_string_lossy();
        let check = |exe: &str, args: &[&str]| {
            if stop {
                self.signal(exe, args, exact, "-TERM")
            } else {
                self.matches(exe, args, exact, false)
            }
        };
        if check("ucode", &["ucode", "-L", &root, source, action]) {
            return true;
        }
        let Ok(exe) = env::current_exe() else {
            return false;
        };
        let Some(worker) = exe.to_str() else {
            return false;
        };
        // Match the actual argument boundaries. Commas are significant in
        // paths, unlike the provider filter lists accepted by matches().
        let current = argv(&self.pid);
        let Some((program, tail)) = current.split_first() else {
            return false;
        };
        let [protocol, target, rest @ ..] = tail else {
            return false;
        };
        let mut rest = rest;
        if protocol != "router-v1" || target != module || base(program) != base(worker) {
            return false;
        }
        let running = executable(&self.pid);
        if running.trim_end_matches(" (deleted)") != worker.trim_end_matches(" (deleted)") {
            return false;
        }
        let resolved = fs::canonicalize(source).unwrap_or_else(|_| source.into());
        let mut libraries = vec![];
        while let [flag, path, remaining @ ..] = rest {
            if flag != "--library" {
                break;
            }
            libraries.push(Path::new(path));
            rest = remaining;
        }
        let offset = match rest {
            [via, interpreter, path, ..] if via == "--ucode" => {
                if path != source && Path::new(path) != resolved {
                    return false;
                }
                if !libraries.is_empty()
                    && libraries != router.libraries
                    && !(resolved != Path::new(source) && libraries == [lib.as_path()])
                {
                    return false;
                }
                // One side can have the bare command name, the other
                // /proc/self/exe. Require the same resolved interpreter.
                let expected = router.interpreter.to_string_lossy();
                if *interpreter != expected {
                    let resolve = |name: &str| which(name).and_then(|p| p.canonicalize().ok());
                    if !resolve(interpreter).is_some_and(|v| resolve(&expected) == Some(v)) {
                        return false;
                    }
                }
                3
            }
            [path, ..] if *path == root && libraries.is_empty() => 1,
            _ => return false,
        };
        if rest.get(offset).is_none_or(|s| s != action) || exact && rest.len() != offset + 1 {
            return false;
        }
        let args = current[..current.len() - rest.len() + offset + 1]
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        check(worker, &args)
    }
    pub fn signal(&self, exe: &str, args: &[&str], exact: bool, signal: &str) -> bool {
        self.matches(exe, args, exact, true) && signal_pid(&self.pid, signal)
    }
}
pub(super) fn signal_pid(pid: &str, signal: &str) -> bool {
    valid_pid(pid)
        && pid != "1"
        && matches!(signal, "-15" | "-9" | "-0" | "-HUP" | "-TERM" | "-KILL")
        && quiet("sh", &["-c", "kill \"$1\" \"$2\"", "prokop", signal, pid])
}

// A foreground OpenWrt command is a waiting ucode dispatcher and its
// worker. LuCI and existing PID-file consumers track the PID returned by
// the launcher. Direct invocations have no such parent.
pub(super) fn foreground_pid(router: &Router, module: &str) -> u32 {
    let own = std::process::id();
    let Some(pid) = stat_field(&own.to_string(), 1) else {
        return own;
    };
    if base(&executable(&pid)) != "ucode" {
        return own;
    }
    let argv = argv(&pid);
    let Some(path) = argv
        .get(3)
        .filter(|_| argv.get(1).is_some_and(|v| v == "-L"))
    else {
        return own;
    };
    let Ok(file) = fs::canonicalize(path) else {
        return own;
    };
    if file == router.lib.join(format!("{module}.uc")) {
        pid.parse().unwrap_or(own)
    } else {
        own
    }
}

// Daemons with their own PID files must not leave a waiting interpreter
// behind. Keep the old ucode identity valid across an in-place upgrade.
pub(super) struct Worker<'a> {
    router: &'a Router,
    module: &'a str,
    pidfile: String,
    source: String,
}
impl<'a> Worker<'a> {
    pub fn new(router: &'a Router, module: &'a str, script: &str, pid: &str, file: &str) -> Self {
        let source = env_or(
            script,
            &router
                .modules()
                .join(format!("{module}.uc"))
                .to_string_lossy(),
        );
        Self {
            router,
            module,
            source,
            pidfile: runtime_file(pid, file),
        }
    }
    fn check(&self, action: &str, exact: bool, stop: bool) -> Option<String> {
        let id = Identity::load(&self.pidfile)?;
        id.module(self.router, self.module, &self.source, action, exact, stop)
            .then_some(id.pid)
    }
    pub fn running(&self, action: &str) -> Option<String> {
        self.check(action, false, false)
    }
    pub fn remove_own_record(&self) {
        if Identity::load(&self.pidfile)
            .is_some_and(|id| id.pid == my_pid() && ticks(&id.pid) == Some(id.ticks))
        {
            remove_file(&self.pidfile);
        }
    }
    pub fn stop_action(&self, action: &str, exact: bool) -> bool {
        let stopped = self.check(action, exact, true).is_some();
        remove_file(&self.pidfile);
        stopped
    }
    pub fn stop(&self) {
        self.stop_action("worker", true);
    }
    pub fn start(&self) -> Result<()> {
        self.start_with("worker", &[])
    }
    pub fn start_with(&self, action: &str, args: &[&str]) -> Result<()> {
        fs::create_dir_all(state_dir())?;
        let lib = self.router.modules();
        let native = self.router.lib.join(format!("{}.uc", self.module));
        let same = native
            .canonicalize()
            .ok()
            .is_some_and(|path| Some(path) == fs::canonicalize(&self.source).ok());
        let mut child = if same {
            let exe = env::current_exe()?;
            detached(
                exe.to_str().ok_or_else(failed)?,
                &[
                    "router-v1",
                    self.module,
                    "--ucode",
                    &self.router.interpreter.to_string_lossy(),
                    &self.source,
                    action,
                ],
            )
            .args(args)
            .spawn()?
        } else {
            detached(
                "ucode",
                &["-L", &lib.to_string_lossy(), &self.source, action],
            )
            .args(args)
            .spawn()?
        };
        if let Err(err) = Identity::record(&self.pidfile, child.id()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
        Ok(())
    }
}

pub(super) struct Listener {
    pub port: u16,
    pub loopback: bool,
    pub inode: u64,
}
pub(super) fn listeners(root: &Path, ports: &[u16]) -> io::Result<Vec<Listener>> {
    use std::io::{BufRead, BufReader};
    let mut rows = vec![];
    for table in ["tcp", "tcp6"] {
        let file = match fs::File::open(root.join("net").join(table)) {
            Err(e) if table == "tcp6" && e.kind() == io::ErrorKind::NotFound => continue,
            other => other?,
        };
        for line in BufReader::new(file).lines() {
            let line = line?;
            let mut fields = line.split_ascii_whitespace();
            let Some((host, hex)) = fields.nth(1).and_then(|s| s.rsplit_once(':')) else {
                continue;
            };
            if fields.nth(1) != Some("0A") {
                continue;
            }
            let Ok(port) = u16::from_str_radix(hex, 16) else {
                continue;
            };
            if !ports.contains(&port) {
                continue;
            }
            let Some(inode) = fields.nth(5).and_then(decimal) else {
                continue;
            };
            rows.push(Listener {
                port,
                inode,
                loopback: host.eq_ignore_ascii_case("0100007f")
                    || host.eq_ignore_ascii_case("7f000001"),
            });
        }
    }
    Ok(rows)
}
pub(super) fn sockets(root: &Path, pid: &str) -> std::collections::HashSet<u64> {
    if !valid_pid(pid) {
        return Default::default();
    }
    fs::read_dir(root.join(pid).join("fd"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|fd| {
            let name = fs::read_link(fd.path()).ok()?;
            decimal(name.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?).filter(|v| *v != 0)
        })
        .collect()
}
