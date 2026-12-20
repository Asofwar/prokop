//! PID files bind queue numbers to process start ticks. A process found by
//! scanning /proc can block a trial but never authorizes a signal.
use super::*;
use process::Identity;
use std::time::Duration;
#[derive(Clone)]
pub(super) struct Entry {
    pub queue: u64,
    pub argv: Vec<String>,
    pub path: PathBuf,
}
impl Entry {
    pub fn record(&self) -> Value {
        json!({"queue":self.queue,"argv":self.argv,"pidfile":self.path})
    }
    pub fn status(&self) -> Step {
        if Identity::load(&self.path).is_some_and(|id| matches(&id, &self.argv, true)) {
            Ok(())
        } else {
            Err("nfqws_died")
        }
    }
}
fn matches(saved: &Identity, argv: &[String], exact: bool) -> bool {
    let Some(bin) = argv.first() else {
        return false;
    };
    let exe = process::executable(&saved.pid);
    let exe = exe.trim_end_matches(" (deleted)");
    if exe != bin && !fs::canonicalize(bin).is_ok_and(|p| !exe.is_empty() && p == Path::new(exe)) {
        // A launch wrapper can exec the real binary in another directory.
        // Allow this only for our own direct child with the full argv.
        if !exact
            || process::stat_field(&saved.pid, 1).as_deref() != Some(&my_pid())
            || process::argv(&saved.pid).first() != Some(bin)
        {
            return false;
        }
    }
    let args: Vec<_> = argv.iter().map(String::as_str).collect();
    saved.matches(bin, &args, exact, true)
}
impl Trial<'_> {
    fn pidfile(&self, q: u64) -> PathBuf {
        self.dir.join(format!("nfqws-{q}.pid"))
    }
    pub(super) fn entry(&self, c: &Value, q: u64, debug: bool) -> Entry {
        let mut argv = self.catalog.prefix(&c.s("provider"), &q.to_string());
        argv.extend(c.s("nfqws_opt").split_ascii_whitespace().map(str::to_owned));
        if debug {
            argv.push(format!(
                "--debug=@{}",
                self.work().join("nfqws.debug").display()
            ));
        }
        Entry {
            queue: q,
            argv,
            path: self.pidfile(q),
        }
    }
    fn signatures(&self, q: u64) -> Vec<Vec<String>> {
        let mut result = vec![];
        for p in ["zapret", "zapret2"] {
            let mut prefix = self.catalog.prefix(p, &q.to_string());
            prefix.truncate(3);
            result.push(prefix);
        }
        result
    }
    pub(super) fn orphans(&self) -> Vec<Value> {
        let mut found = vec![];
        let binaries = [
            self.catalog.binary("zapret"),
            self.catalog.binary("zapret2"),
        ];
        let real: Vec<PathBuf> = binaries
            .iter()
            .filter_map(|b| fs::canonicalize(b).ok())
            .collect();
        for e in fs::read_dir("/proc").into_iter().flatten().flatten() {
            let pid = e.file_name().to_string_lossy().into_owned();
            if !process::valid_pid(&pid) {
                continue;
            }
            let exe = process::executable(&pid);
            let exe = exe.trim_end_matches(" (deleted)");
            if exe.is_empty()
                || (!binaries.iter().any(|b| b == exe) && !real.iter().any(|b| b == Path::new(exe)))
            {
                continue;
            }
            let Some(q) = process::argv(&pid)
                .get(1)
                .and_then(|s| s.strip_prefix("--qnum="))
                .and_then(decimal)
                .filter(|q| self.in_range(*q))
            else {
                continue;
            };
            let Some(ticks) = process::ticks(&pid) else {
                continue;
            };
            let id = Identity { pid, ticks };
            if self
                .signatures(q)
                .iter()
                .any(|prefix| matches(&id, prefix, false))
            {
                found.push(json!({"pid":decimal(&id.pid),"queue":q}));
            }
        }
        found
    }
    pub(super) fn entries(&self, active: &Value) -> Vec<Entry> {
        let mut result = BTreeMap::new();
        for row in active.items("nfqws") {
            let Some(q) = decimal(&row.s("queue")).filter(|q| self.in_range(*q)) else {
                continue;
            };
            if row["argv"].is_array() {
                result.insert(
                    q,
                    Entry {
                        queue: q,
                        path: self.pidfile(q),
                        argv: row.list("argv"),
                    },
                );
            }
        }
        for e in fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = e.file_name();
            let Some(q) = name
                .to_str()
                .and_then(|n| n.strip_prefix("nfqws-"))
                .and_then(|n| n.strip_suffix(".pid"))
                .and_then(decimal)
            else {
                continue;
            };
            result.entry(q).or_insert_with(|| Entry {
                queue: q,
                path: e.path(),
                argv: vec![],
            });
        }
        result.into_values().collect()
    }
    fn reap(&mut self) {
        self.children
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
    }
    pub(super) fn stop(&mut self, entry: &Entry) -> &'static str {
        let Some(saved) = Identity::load(&entry.path) else {
            return "stale";
        };
        if !self.in_range(entry.queue) {
            return "stale";
        }
        let exact = !entry.argv.is_empty();
        for prefix in self.signatures(entry.queue) {
            if exact && !entry.argv.starts_with(&prefix) {
                continue;
            }
            let argv = if exact { &entry.argv } else { &prefix };
            if !matches(&saved, argv, exact) {
                continue;
            }
            let args = argv.iter().map(String::as_str).collect::<Vec<_>>();
            for (signal, limit, outcome) in [("-TERM", 3, "stopped"), ("-KILL", 2, "killed")] {
                if matches(&saved, argv, exact) {
                    saved.signal(&argv[0], &args, exact, signal);
                }
                for _ in 0..limit * 20 {
                    self.reap();
                    if !matches(&saved, argv, exact) {
                        return outcome;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            return if matches(&saved, argv, exact) {
                "failed"
            } else {
                "killed"
            };
        }
        self.reap();
        "stale"
    }
    pub(super) fn start(&mut self, e: &Entry) -> Step<(u32, Value)> {
        if e.path.exists() {
            return Err("nfqws_start_failed");
        }
        let log = fs::File::create(self.work().join(format!("nfqws-{}.log", e.queue)))
            .map_err(|_| "nfqws_start_failed")?;
        let mut child = Command::new(&e.argv[0])
            .args(&e.argv[1..])
            .stdin(Stdio::null())
            .stdout(log.try_clone().map_err(|_| "nfqws_start_failed")?)
            .stderr(log)
            .spawn()
            .map_err(|_| "nfqws_start_failed")?;
        let pid = child.id();
        let Ok(saved) = Identity::record(&e.path, pid) else {
            // This handle is our unreaped direct child, even if the PID file
            // cannot be created. Never leave an unrecorded listener behind.
            let _ = child.kill();
            let _ = child.wait();
            return Err("nfqws_start_failed");
        };
        self.children.push(child);
        let wait = number_env("PROKOP_AUTOTUNE_LISTENER_WAIT", 5);
        for i in 0..=wait.saturating_mul(20) {
            self.checkpoint()?;
            self.reap();
            if !self.children.iter().any(|c| c.id() == pid) {
                return Err("nfqws_start_failed");
            }
            if matches(&saved, &e.argv, true) {
                let listener = self.listener(e.queue);
                if listener.is_object() {
                    return Ok((pid, listener));
                }
            }
            if i < wait.saturating_mul(20) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        Err(if matches(&saved, &e.argv, true) {
            "nfqws_listener_missing"
        } else {
            "nfqws_start_failed"
        })
    }
}
