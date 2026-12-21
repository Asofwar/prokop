use super::*;
use std::io::{Read, Seek, SeekFrom};
use std::thread;

pub(super) fn poll(secs: u64, mut condition: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if condition() {
            return true;
        }
        if start.elapsed() >= Duration::from_secs(secs) {
            return false;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn trim_log(path: &Path) -> io::Result<()> {
    let limit = number_env("PROKOP_PROVIDER_LOG_MAX_BYTES", 262144);
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() <= limit {
        return Ok(());
    }
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let keep = limit / 2;
    file.seek(SeekFrom::Start(meta.len() - keep))?;
    let mut tail = Vec::new();
    (&mut file).take(keep).read_to_end(&mut tail)?;
    let start = tail.iter().position(|b| *b == b'\n').map_or(0, |n| n + 1);
    // Retain the inode referenced by the supervisor and its child.
    file.rewind()?;
    file.set_len(0)?;
    file.write_all(b"[log trimmed by Prokop]\n")?;
    file.write_all(&tail[start..])
}
fn stamped(text: &str) {
    println!("{} {text}", output("date", &["+%Y-%m-%d %H:%M:%S"]).trim());
    let _ = io::stdout().flush();
}
fn backoff(previous: u64, base: u64, elapsed: u64) -> u64 {
    if previous == 0 || elapsed >= number_env("PROKOP_PROVIDER_RESPAWN_RESET_AFTER", 300) {
        base
    } else {
        previous
            .saturating_mul(2)
            .min(number_env("PROKOP_PROVIDER_RESPAWN_MAX_DELAY", 300).max(1))
    }
}
impl Provider<'_> {
    pub(super) fn child_args(&self) -> Vec<String> {
        let mut args = vec![self.bin.clone()];
        if self.bye() {
            args.extend(["--ip".to_owned(), listen(), "--port".to_owned()]);
        }
        args
    }
    fn command(&self, number: &str, raw: &str) -> Command {
        let mut cmd = if self.bye() {
            let limit = number_env("BYEDPI_OPEN_FILES_LIMIT", 4096).to_string();
            // Only ulimit needs a shell. Neither the settings nor the
            // provider options are ever interpolated into a script.
            let mut cmd = command(
                "sh",
                &[
                    "-c",
                    r#"ulimit -n "$1" 2>/dev/null || :; shift; exec "$@""#,
                    "prokop",
                    &limit,
                ],
            );
            cmd.args(self.child_args()).arg(number);
            cmd
        } else {
            let mut cmd = Command::new(&self.bin);
            cmd.arg(format!("--qnum={number}"))
                .args(self.config.list("base_args"));
            cmd
        };
        cmd.args(raw.split_ascii_whitespace()).stdin(Stdio::null());
        cmd
    }
    fn serve(&self, number: &str, raw: &str, file: &Path) -> Result<i32> {
        let mut child = self.command(number, raw).spawn()?;
        let id = match Identity::record(file, child.id()) {
            Ok(v) => v,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let status = child.wait()?;
        if Identity::load(file).is_some_and(|saved| saved.pid == id.pid && saved.ticks == id.ticks)
        {
            remove_file(file);
        }
        Ok(status.code().unwrap_or(1))
    }
    pub(super) fn supervisor(&self, args: &[&str]) -> Result<()> {
        let [name, number, raw, path] = args else {
            return Err(failed());
        };
        require(
            valid_name(name)
                && number.parse::<u16>().is_ok()
                && Path::new(path) == self.child(name),
        )?;
        if env::var_os("PROKOP_SUPERVISOR_GATE").is_some() {
            let mut gate = [0; 1];
            io::stdin().read_exact(&mut gate)?;
            require(gate == [1])?;
        }
        let wrapper = std::process::id().to_string();
        let owned = wrapper != my_pid();
        let parent = ticks(&wrapper);
        let alive = || {
            !owned
                || (stat_field(&my_pid(), 1).as_deref() == Some(&wrapper)
                    && ticks(&wrapper) == parent)
        };
        let log = self.log_path(name);
        let counter = log.with_extension("restarts");
        let base = decimal(&self.config.s("respawn_delay"))
            .filter(|v| *v > 0)
            .unwrap_or(5);
        let mut delay = 0;
        while alive() {
            let _ = trim_log(&log);
            if !self.available() {
                delay = backoff(delay, base, 0);
                stamped(&format!(
                    "Provider {} is not executable; retrying in {delay} seconds",
                    self.bin
                ));
            } else {
                let start = Instant::now();
                let rc = self.serve(number, raw, Path::new(path)).unwrap_or(1);
                delay = backoff(delay, base, start.elapsed().as_secs());
                let count = decimal(&head(&counter))
                    .unwrap_or_default()
                    .saturating_add(1);
                let _ = replace(&counter, format!("{count}\n").as_bytes(), 0o600);
                let _ = trim_log(&log);
                stamped(&format!(
                    "{} for rule {name} exited with code {rc}; respawning in {delay} seconds",
                    self.config.s("binary_name")
                ));
            }
            if owned {
                poll(delay, || !alive());
            } else {
                thread::sleep(Duration::from_secs(delay));
            }
        }
        Ok(())
    }
    fn launch_one(&self, rule: &Rule, index: usize) -> Result<Identity> {
        let name = &rule.name;
        let number = rule.number;
        let address = if self.bye() {
            format!("{}:{number}", listen())
        } else {
            format!("queue {number} with mark 0x{:08x}", mark(self.kind, index)?)
        };
        log(
            "info",
            &format!(
                "Starting {} for rule '{name}' on {address}",
                self.config.s("binary_name")
            ),
        );
        let file = self.log_path(name);
        if fs::symlink_metadata(&file).is_ok_and(|v| !v.is_file()) {
            return Err(failed());
        }
        let log = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(file)?;
        let exe = env::current_exe()?;
        let mut cmd = detached(
            exe.to_str().ok_or_else(failed)?,
            &["router-v1", &self.module],
        );
        cmd.arg(self.router.modules())
            .arg("supervisor")
            .arg(name)
            .arg(number.to_string())
            .arg(&rule.options)
            .arg(self.child(name))
            .env("PROKOP_SUPERVISOR_GATE", "1")
            .stdin(Stdio::piped())
            .stderr(log.try_clone()?)
            .stdout(log);
        let mut child = cmd.spawn()?;
        // A failed PID write cannot leave a provider running untracked.
        let file = self.parent(name);
        let outcome = Identity::record(&file, child.id()).and_then(|id| {
            if let Err(e) = child.stdin.take().ok_or_else(failed)?.write_all(&[1]) {
                remove_file(&file);
                return Err(e.into());
            }
            Ok(id)
        });
        outcome.inspect_err(|_| {
            let _ = child.kill();
            let _ = child.wait();
        })
    }
    pub(super) fn launch(&self, plan: Vec<Rule>) -> Result<()> {
        if plan.is_empty() {
            return Ok(());
        }
        self.dirs()?;
        let started = Instant::now();
        let mut owners = Vec::new();
        let result = (|| {
            for (i, rule) in plan.iter().enumerate() {
                owners.push((&rule.name, self.launch_one(rule, i)?));
            }
            poll(5, || {
                owners.iter().any(|(_, id)| !ownership::live(id))
                    || owners.iter().all(|(name, id)| self.ready(name, id))
            });
            thread::sleep(Duration::from_secs(1).saturating_sub(started.elapsed()));
            for (name, id) in &owners {
                if !self.ready(name, id) {
                    let binary = self.config.s("binary_name");
                    let file = self.log_path(name);
                    let why = if ownership::live(id) {
                        format!("{binary} supervisor started for rule '{name}', but {binary} is not running")
                    } else {
                        format!("{binary} failed to start for rule '{name}'")
                    };
                    log(
                        "fatal",
                        &format!("{why}. Check {}. Aborted.", file.display()),
                    );
                    return Err(failed());
                }
            }
            Ok(())
        })();
        if result.is_err() {
            self.cleanup_launch(&owners);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_provider_backs_off_until_stable() {
        for (prior, age, next) in [
            (0, 0, 5),
            (5, 1, 10),
            (160, 1, 300),
            (300, 1, 300),
            (300, 300, 5),
        ] {
            assert_eq!(backoff(prior, 5, age), next);
        }
    }

    #[test]
    fn trim_retains_the_inode_and_latest_complete_lines() {
        use std::os::unix::fs::MetadataExt;
        let path = env::temp_dir().join(format!(
            "prokop-trim-{}-{}",
            std::process::id(),
            now().as_nanos()
        ));
        let log: String = (0..10_000)
            .map(|i| format!("line {i:04} of the provider output\n"))
            .collect();
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .unwrap();
        file.write_all(log.as_bytes()).unwrap();
        let ino = file.metadata().unwrap().ino();
        trim_log(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let after = fs::metadata(&path).unwrap().ino();
        fs::remove_file(path).unwrap();
        assert_eq!(after, ino);
        assert!(text.len() <= 262144);
        assert!(!text.contains("line 0000"));
        assert!(text.ends_with("line 9999 of the provider output\n"));
        assert!(text.lines().nth(1).unwrap().starts_with("line "));
    }
}
