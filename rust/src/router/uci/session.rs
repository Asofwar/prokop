//! A private edit imports only the committed file. Never merge, clear or
//! publish someone else's deltas from /tmp/.uci or a LuCI session.
use super::*;
use std::os::unix::fs::MetadataExt;

pub(super) struct Edit {
    pub name: String,
    pub data: Data,
    pub changed: bool,
    pub failed: bool,
    file: PathBuf,
    before: Vec<u8>,
}

impl Edit {
    pub fn open(name: &str, path: &str, flat: Option<&PathBuf>) -> Option<Self> {
        let (file, before, data) = if let Some(path) = flat {
            (
                path.clone(),
                vec![],
                Data::Flat(Flat::read(path.clone(), name)),
            )
        } else {
            let file = Path::new(path).canonicalize().ok()?;
            if !file.is_file() {
                return None;
            }
            let before = fs::read(&file).ok()?;
            let pkg = Package::parse(name, &before)?;
            (file, before, Data::Uci(pkg))
        };
        Some(Self {
            name: name.into(),
            data,
            changed: false,
            failed: false,
            file,
            before,
        })
    }

    pub fn save(&mut self, conflict: &mut bool, option: Option<&str>) -> io::Result<bool> {
        if self.failed || !self.changed {
            return Ok(!self.failed);
        }
        let data = match &mut self.data {
            Data::Flat(flat) => {
                let logged = match option {
                    Some(key) => fixture::log("commit-option", key),
                    None => fixture::log("commit", &self.name),
                };
                if logged {
                    flat.save()?;
                }
                return Ok(logged);
            }
            Data::Uci(pkg) => pkg
                .export()
                .ok_or_else(|| io::Error::other("libuci export failed"))?,
        };
        if data == self.before {
            return Ok(true);
        }
        self.publish(&data, conflict)
    }

    /// Retain the exact pre-edit bytes in RAM. Only undo our own committed
    /// version, even if another UCI writer takes over during verification.
    pub fn verified(mut self, verify: impl FnOnce() -> bool) -> io::Result<bool> {
        let Data::Uci(pkg) = &mut self.data else {
            return Err(io::Error::other("requires a file edit"));
        };
        if self.failed || !self.changed {
            return Err(io::Error::other("incomplete UCI edit"));
        }
        let after = pkg
            .export()
            .ok_or_else(|| io::Error::other("libuci export failed"))?;
        self.publish(&after, &mut false)?;
        if verify() {
            return Ok(true);
        }
        let backup = std::mem::replace(&mut self.before, after);
        self.publish(&backup, &mut false)?;
        Ok(false)
    }

    fn publish(&self, data: &[u8], conflict: &mut bool) -> io::Result<bool> {
        let tmp = self.file.with_file_name(format!(".prokop-uci-{}", stamp()));
        // Keep the descriptor (and its flock) alive through the rename.
        let mut held = None;
        let mode = if self.name == package() {
            0o600
        } else {
            fs::metadata(&self.file)?.mode() & 0o777
        };
        let result = publish_checked(&self.file, &tmp, data, mode, false, || {
            fs::File::open(&tmp)?.sync_all()?;
            let lock = fs::File::open(&self.file)?;
            lock.lock()?;
            let current = fs::metadata(&self.file)?;
            let locked = lock.metadata()?;
            if locked.dev() != current.dev()
                || locked.ino() != current.ino()
                || fs::read(&self.file)? != self.before
            {
                *conflict = true;
                return Err(io::Error::other("UCI file changed during edit"));
            }
            held = Some(lock);
            Ok(())
        });
        drop(held);
        result?;
        // The edit is already visible. Never report a retryable failure
        // after rename, even on filesystems without directory fsync.
        if let Some(dir) = self.file.parent() {
            let _ = fs::File::open(dir).and_then(|f| f.sync_all());
        }
        Ok(true)
    }
}
