//! The lock is shared across processes and upgrades. Publish the
//! entire directory with rename, never an empty lock followed by its PID.
//! An owner record's filename identifies exactly the process being removed.
use super::*;
use process::{stat_field, ticks, valid_pid, Identity};
use std::os::unix::fs::DirBuilderExt;
use std::time::{Duration, Instant};

fn record(dir: &Path, name: &str) -> Option<Identity> {
    let (pid, start) = if name == "pid" {
        let data = read(dir.join(name));
        let mut fields = data.lines().map(str::trim);
        (
            fields.next()?.to_string(),
            fields.next().unwrap_or_default().to_string(),
        )
    } else {
        let (p, t) = name.strip_prefix("owner.")?.split_once('.')?;
        if t.is_empty() {
            return None;
        }
        (p.into(), t.into())
    };
    (valid_pid(&pid) && start.bytes().all(|b| b.is_ascii_digit()))
        .then_some(Identity { pid, ticks: start })
}

pub(super) fn record_owner(name: &str) -> Option<Identity> {
    let (pid, ticks) = name.strip_prefix("owner.")?.split_once('.')?;
    (valid_pid(pid) && decimal(ticks).is_some()).then(|| Identity {
        pid: pid.into(),
        ticks: ticks.into(),
    })
}

fn running(id: &Identity) -> bool {
    ticks(&id.pid).is_some_and(|now| id.ticks.is_empty() || now == id.ticks)
}

enum Lock {
    Missing,
    Other,
    Setup,
    Held(String),
    Stale(Vec<String>),
}

fn inspect(dir: &Path) -> Lock {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return Lock::Missing;
    };
    if !meta.is_dir() {
        return Lock::Other;
    }
    let mut recorded = false;
    let mut files = vec![];
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if let Some(id) = record(dir, &name) {
            if running(&id) {
                return Lock::Held(id.pid);
            }
            recorded = true;
        }
        files.push(name);
    }
    if !recorded
        && meta
            .modified()
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age < Duration::from_secs(5))
    {
        return Lock::Setup;
    }
    Lock::Stale(files)
}

pub(super) fn owner(dir: impl AsRef<Path>) -> String {
    if let Lock::Held(pid) = inspect(dir.as_ref()) {
        pid
    } else {
        String::new()
    }
}

pub(super) fn acquire(dir: impl AsRef<Path>, pid: &str) -> bool {
    let dir = dir.as_ref();
    let Some(start) = ticks(pid) else {
        return false;
    };
    let me = std::process::id();
    let Some(mine) = ticks(&me.to_string()) else {
        return false;
    };
    let Some(file) = dir.file_name() else {
        return false;
    };
    let mut file = file.to_owned();
    file.push(format!(".new.{me}.{mine}"));
    let pending = dir.with_file_name(file);
    let path = pending.join(format!("owner.{pid}.{start}"));
    if fs::DirBuilder::new().mode(0o755).create(&pending).is_err() {
        return false;
    }
    if checked_file(&path, format!("{pid}\n{start}\n")).is_ok() {
        for _ in 0..3 {
            match inspect(dir) {
                Lock::Setup | Lock::Held(_) => break,
                Lock::Other => remove_file(dir),
                Lock::Missing => {}
                Lock::Stale(entries) => {
                    #[cfg(feature = "test-fixtures")]
                    if let Ok(gate) = env::var("PROKOP_TEST_STALE_LOCK") {
                        if !quiet(&gate, &[]) {
                            return false;
                        }
                    }
                    for entry in entries {
                        if record(dir, &entry).is_some_and(|id| running(&id)) {
                            break;
                        }
                        let path = dir.join(entry);
                        if fs::remove_file(&path).is_err() {
                            let _ = fs::remove_dir(path);
                        }
                    }
                }
            }
            if fs::rename(&pending, dir).is_ok() {
                return true;
            }
        }
    }
    remove_file(path);
    let _ = fs::remove_dir(pending);
    false
}

pub(super) fn wait(dir: &str, pid: &str, timeout: u64) -> bool {
    wait_interval(dir, pid, timeout, 2)
}
pub(super) fn wait_interval(dir: &str, pid: &str, timeout: u64, interval: u64) -> bool {
    let now = Instant::now();
    while !acquire(dir, pid) {
        if now.elapsed().as_secs() >= timeout {
            return false;
        }
        #[cfg(feature = "test-fixtures")]
        if let Some(path) = env::var_os("PROKOP_TEST_LOCK_WAIT") {
            let _ = replace(
                Path::new(&path),
                format!("{} {dir}\n", my_pid()).as_bytes(),
                0o600,
            );
        }
        sleep_seconds(interval);
    }
    true
}

pub(super) fn ancestor(owner: &str) -> bool {
    let mut pid = std::process::id().to_string();
    for _ in 0..128 {
        if pid == owner {
            return true;
        }
        let Some(ppid) = stat_field(&pid, 1) else {
            return false;
        };
        pid = ppid;
    }
    false
}

pub(super) fn release(dir: impl AsRef<Path>, pid: &str) -> bool {
    let dir = dir.as_ref();
    if !fs::symlink_metadata(dir).is_ok_and(|s| s.is_dir()) {
        return false;
    }
    let mut released = false;
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let Some(id) = record(dir, &entry.file_name().to_string_lossy()) else {
            continue;
        };
        if (if pid.is_empty() {
            ancestor(&id.pid)
        } else {
            pid == id.pid
        }) && running(&id)
        {
            released |= fs::remove_file(entry.path()).is_ok();
        }
    }
    if released {
        let _ = fs::remove_dir(dir);
    }
    released
}

pub(super) fn busy(dir: impl AsRef<Path>) -> bool {
    matches!(inspect(dir.as_ref()), Lock::Setup | Lock::Held(_))
}

pub(super) struct Guard {
    dir: PathBuf,
    pid: String,
}
impl Guard {
    pub fn try_acquire(path: impl Into<PathBuf>) -> Option<Self> {
        let dir = path.into();
        let pid = my_pid();
        if !acquire(&dir, &pid) {
            return None;
        }
        Some(Self { dir, pid })
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        release(&self.dir, &self.pid);
    }
}

/// Snapshot and autotune transactions require a live *command* owner,
/// not just a live PID. A nested verifier may publish a second record.
pub(super) struct Owner {
    dir: PathBuf,
    pub name: String,
    acquired: bool,
}
#[derive(Debug)]
pub(super) enum Refusal {
    Busy,
    Unavailable,
}
impl Owner {
    fn current(dir: PathBuf) -> std::result::Result<Self, Refusal> {
        let pid = my_pid();
        let started = ticks(&pid).ok_or(Refusal::Unavailable)?;
        Ok(Self {
            dir,
            name: format!("owner.{pid}.{started}"),
            acquired: false,
        })
    }
    pub fn join(
        dir: PathBuf,
        parent: &str,
        verify: impl Fn() -> bool,
    ) -> std::result::Result<Self, Refusal> {
        let mut owner = Self::current(dir)?;
        let held = || {
            fs::symlink_metadata(&owner.dir).is_ok_and(|m| m.is_dir())
                && fs::symlink_metadata(owner.dir.join(parent)).is_ok_and(|m| m.is_file())
                && verify()
        };
        if !held() || owner.name == parent || owner.dir.join(&owner.name).exists() {
            return Err(Refusal::Unavailable);
        }
        Identity::record(owner.dir.join(&owner.name), std::process::id())
            .map_err(|_| Refusal::Unavailable)?;
        owner.acquired = true;
        if !held() {
            return Err(Refusal::Unavailable);
        }
        Ok(owner)
    }
    pub fn take(dir: PathBuf, live: impl Fn(&str) -> bool) -> std::result::Result<Self, Refusal> {
        let mut owner = Self::current(dir)?;
        let root = owner.dir.parent().ok_or(Refusal::Unavailable)?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(root)
            .map_err(|_| Refusal::Unavailable)?;
        let pending = owner.dir.with_file_name(format!(
            "{}.new.{}",
            owner
                .dir
                .file_name()
                .ok_or(Refusal::Unavailable)?
                .to_string_lossy(),
            stamp()
        ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&pending)
            .map_err(|_| Refusal::Unavailable)?;
        let mut stage = TempDir(pending);
        Identity::record(stage.0.join(&owner.name), std::process::id())
            .map_err(|_| Refusal::Unavailable)?;
        if !live(&owner.name) {
            return Err(Refusal::Unavailable);
        }
        for _ in 0..3 {
            if fs::rename(&stage.0, &owner.dir).is_ok() {
                stage.0.clear();
                owner.acquired = true;
                return Ok(owner);
            }
            if !fs::symlink_metadata(&owner.dir).is_ok_and(|m| m.is_dir()) {
                remove_file(&owner.dir);
                continue;
            }
            let entries = fs::read_dir(&owner.dir)
                .map_err(|_| Refusal::Unavailable)?
                .collect::<io::Result<Vec<_>>>()
                .map_err(|_| Refusal::Unavailable)?;
            if entries
                .iter()
                .any(|e| live(&e.file_name().to_string_lossy()))
            {
                return Err(Refusal::Busy);
            }
            for item in entries {
                if fs::remove_file(item.path()).is_err() {
                    let _ = fs::remove_dir(item.path());
                }
            }
        }
        Err(Refusal::Unavailable)
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        if self.acquired
            && fs::symlink_metadata(&self.dir).is_ok_and(|m| m.is_dir())
            && fs::remove_file(self.dir.join(&self.name)).is_ok()
        {
            let _ = fs::remove_dir(&self.dir);
        }
    }
}
