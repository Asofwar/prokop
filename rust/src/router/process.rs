//! PID files also carry /proc start ticks. Never signal a process merely
//! because the kernel reused a PID. Recheck identity immediately before kill.
use super::*;

pub(super) fn valid_pid(s: &str) -> bool {
    !s.starts_with('0')
        && s.bytes().all(|b| b.is_ascii_digit())
        && s.parse::<u32>().is_ok_and(|n| n > 0)
}
pub(super) fn stat_fields(data: &str) -> Option<impl Iterator<Item = &str>> {
    Some(data.rsplit_once(") ")?.1.split_ascii_whitespace())
}
pub(super) fn stat_field(pid: &str, n: usize) -> Option<String> {
    if !valid_pid(pid) {
        return None;
    }
    let data = read(format!("/proc/{pid}/stat"));
    let mut fields = stat_fields(&data)?;
    Some(fields.nth(n)?.to_owned())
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
    // A PID is not proof of ownership. Check the executable, unsplit
    // arguments (including paths containing commas) and start time.
    pub fn module(
        &self,
        router: &Router,
        module: &str,
        action: &str,
        exact: bool,
        stop: bool,
    ) -> bool {
        let Some(tick) = ticks(&self.pid) else {
            return false;
        };
        if (stop || !self.ticks.is_empty()) && self.ticks != tick {
            return false;
        }
        let Ok(exe) = env::current_exe() else {
            return false;
        };
        let Some(worker) = exe.to_str() else {
            return false;
        };
        let current = argv(&self.pid);
        let [program, protocol, target, root, op, rest @ ..] = current.as_slice() else {
            return false;
        };
        if protocol != "router-v1"
            || target != module
            || Path::new(root) != router.modules()
            || op != action
            || (exact && !rest.is_empty())
            || base(program) != base(worker)
            || executable(&self.pid).trim_end_matches(" (deleted)")
                != worker.trim_end_matches(" (deleted)")
            || ticks(&self.pid).as_ref() != Some(&tick)
        {
            return false;
        }
        !stop || signal_pid(&self.pid, "-TERM")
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

pub(super) struct Worker<'a> {
    router: &'a Router,
    module: &'a str,
    pidfile: String,
}
impl<'a> Worker<'a> {
    pub fn new(router: &'a Router, module: &'a str, pid: &str, file: &str) -> Self {
        Self {
            router,
            module,
            pidfile: runtime_file(pid, file),
        }
    }
    fn check(&self, action: &str, exact: bool, stop: bool) -> Option<String> {
        let id = Identity::load(&self.pidfile)?;
        id.module(self.router, self.module, action, exact, stop)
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
        let exe = env::current_exe()?;
        let mut child = detached(
            exe.to_str().ok_or_else(failed)?,
            &["router-v1", self.module],
        )
        .arg(lib)
        .arg(action)
        .args(args)
        .spawn()?;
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::io::Read;
    use std::process::{Child, Command, Stdio};

    struct Owned(Child);

    impl Drop for Owned {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    const SCRIPT: &str = "printf X; read -r line";
    fn start(args: &[&str]) -> Owned {
        let mut child = Owned(
            Command::new("bash")
                .args(["-c", SCRIPT])
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let mut byte = [0];
        child
            .0
            .stdout
            .take()
            .unwrap()
            .read_exact(&mut byte)
            .unwrap();
        assert_eq!(byte, [b'X']);
        child
    }

    #[test]
    fn signals_require_live_ticks_executable_and_arguments() {
        let tmp = TempDir::new("/tmp/prokop-process").unwrap();
        let file = tmp.0.join("pid");
        let mut child = start(&["worker"]);
        let record = Identity::record(&file, child.0.id()).unwrap();
        let args = ["bash", "-c", SCRIPT, "worker"];
        let id = Identity::load(&file).unwrap();
        assert_eq!(record.pid, id.pid);
        assert_eq!(record.ticks, id.ticks);
        assert!(id.matches("bash", &args, true, true));
        for ticks in ["", "0", "stale", "1\n2"] {
            fs::write(&file, format!("{}\n{ticks}\n", id.pid)).unwrap();
            if let Some(invalid) = Identity::load(&file) {
                assert!(!invalid.signal("bash", &args, true, "-TERM"));
            }
        }
        assert!(!id.signal("sleep", &args, true, "-TERM"));
        assert!(!id.signal("bash", &args[..3], true, "-TERM"));
        assert!(!id.signal("bash", &["bash", "-c", SCRIPT, "another"], true, "-TERM"));
        assert!(child.0.try_wait().unwrap().is_none());
        assert!(id.signal("bash", &args, true, "-TERM"));
        drop(child.0.stdin.take());
        child.0.wait().unwrap();
        assert!(Identity::record(&file, child.0.id()).is_err());
    }

    #[test]
    fn provider_can_tokenize_comma_separated_options_in_place() {
        let child = start(&[
            "--qnum=4603",
            "--dpi-desync=fake",
            "multisplit",
            "--pos=1,midsld",
        ]);
        let pid = child.0.id().to_string();
        let id = Identity {
            ticks: ticks(&pid).unwrap(),
            pid,
        };
        let mut args = [
            "bash",
            "-c",
            SCRIPT,
            "--qnum=4603",
            "--dpi-desync=fake,multisplit",
            "--pos=1,midsld",
        ];
        assert!(id.matches("bash", &args, true, true));
        assert!(id.matches("bash", &args[..5], false, true));
        assert!(!id.matches("bash", &args[..5], true, true));
        args[4] = "--dpi-desync=fake,multidisorder";
        assert!(!id.matches("bash", &args, true, true));
        args[4] = "--dpi-desync=fake";
        assert!(!id.matches("bash", &args, true, true));
        args[3] = "--qnum=4604";
        assert!(!id.matches("bash", &args[..4], false, true));
        assert_eq!(base("/opt/a,b/nfqws"), "nfqws");
    }
}
