//! Prepare the daemon as root, then give procd only the flags needed to
//! enter its jail. Credentials never appear in the process argument list.
use super::*;
use std::os::unix::fs::{lchown, DirBuilderExt, MetadataExt};

fn stamp_path() -> PathBuf {
    env_or(
        "PROKOP_TORRSERVER_OPTIONS",
        "/var/run/prokop-torrserver.options",
    )
    .into()
}
fn options(cfg: &Value) -> Result<String> {
    let auth = cfg.on("torrserver_auth_enabled");
    let flags = json!([
        auth,
        cfg.on("torrserver_jail"),
        auth.then(|| cfg.s("torrserver_auth_user")),
        auth.then(|| cfg.s("torrserver_auth_password"))
    ]);
    digest("sha256sum", &json_text(&flags), 64)
}
fn give(path: &Path, ids: account::Ids) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    require(m.is_dir() || m.is_file() && m.nlink() == 1)?;
    if m.uid() != ids.uid || m.gid() != ids.gid {
        #[cfg(feature = "test-fixtures")]
        if let Some(log) = env::var_os("PROKOP_TEST_CHOWN_LOG") {
            use std::io::Write;
            let mut out = OpenOptions::new().append(true).open(log)?;
            writeln!(out, "{}:{} {}", ids.uid, ids.gid, path.display())?;
            return Ok(());
        }
        lchown(path, Some(ids.uid), Some(ids.gid))?;
    }
    Ok(())
}
impl Server {
    pub(super) fn service_changed(&self, router: &Router) -> Result<bool> {
        let previous = read(stamp_path());
        let current = options(&router.settings()?)?;
        Ok(if previous.is_empty() {
            options(&Value::Null)? != current
        } else {
            previous.trim() != current
        })
    }

    pub(super) fn service_plan(&self, router: &Router, procd: bool) -> Result<()> {
        let root = Path::new(&self.dir);
        if !executable(&self.bin) || !exists(&self.marker) {
            return Ok(());
        }
        require(fs::symlink_metadata(root)?.is_dir() && self.managed(true).is_some())?;
        let cfg = router.settings()?;
        let jail = cfg.on("torrserver_jail");
        if jail && !executable(env_or("PROKOP_UJAIL", "/sbin/ujail")) {
            return Err(invalid("TorrServer isolation requires procd-ujail"));
        }
        let ids = account::ensure_user("torrserver", "TorrServer", &self.data)
            .ok_or_else(|| invalid("Could not prepare TorrServer service account"))?;
        fs::set_permissions(root, fs::Permissions::from_mode(0o755))?;
        let data = Path::new(&self.data);
        if !exists(data) {
            fs::DirBuilder::new().mode(0o750).create(data)?;
        }
        require(fs::symlink_metadata(data)?.is_dir())?;
        give(data, ids)?;
        for name in ["config.db", "settings.json", "viewed.json", "rutor.ls"] {
            let old = root.join(name);
            let new = data.join(name);
            if fs::symlink_metadata(&new).is_err()
                && fs::symlink_metadata(&old).is_ok_and(|m| m.is_file() && m.nlink() == 1)
            {
                fs::rename(old, &new)?;
            }
            if fs::symlink_metadata(&new).is_ok() {
                give(&new, ids)?;
            }
        }
        let auth = self.prepare_auth(router)?;
        if auth == "on" {
            give(Path::new(&self.accounts), ids)?;
        }
        // A concurrent UCI change must trigger a reload, not a stale stamp.
        let signature = options(&cfg)?;
        require(options(&router.settings()?)? == signature)?;
        replace(&stamp_path(), signature.as_bytes(), 0o600)?;
        let mem = self.memlimit().unwrap_or(0);
        if procd {
            // Two blank-line terminated argv vectors. rc.common passes
            // each field literally, including paths containing spaces.
            require(!self.dir.contains(['\n', '\r']))?;
            println!("{}\n-d\n{}\n-p\n8090", self.bin, self.data);
            if auth == "on" {
                println!("--httpauth");
            }
            println!("\nGODEBUG=madvdontneed=1\nHOME={}", self.data);
            if mem > 0 {
                println!("GOMEMLIMIT={mem}MiB");
            }
            println!("\n{}", if jail { "jail" } else { "plain" });
            if jail {
                println!("ro {}\nrw {}", self.bin, self.data);
            }
        } else {
            // The original service-plan format is also a public worker API.
            println!("{auth} {} {mem}", u8::from(jail));
        }
        if jail {
            for file in [
                "/dev/null",
                "/dev/urandom",
                "/etc/ssl",
                "/etc/resolv.conf",
                "/tmp/resolv.conf",
                "/tmp/resolv.conf.d",
                "/tmp/resolv.conf.auto",
                "/etc/hosts",
                "/etc/TZ",
                "/etc/localtime",
            ] {
                if exists(file) {
                    println!("ro {file}");
                }
            }
            for path in self.disk_cache_dirs() {
                println!("rw {path}");
            }
        }
        Ok(())
    }
}
