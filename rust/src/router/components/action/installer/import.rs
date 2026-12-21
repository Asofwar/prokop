//! One-way data import. The source stays installed until Rust has migrated
//! and validated a private copy. The journal survives a power failure between
//! package removal and activation, so retry never imports a default file.
use super::*;
use std::os::unix::fs::DirBuilderExt;

#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
pub(super) enum Source {
    Forkop,
    Podkop,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub(super) struct Import {
    source: Source,
    pub enabled: bool,
    pub running: bool,
    pub removing: bool,
    pub ru: bool,
    #[serde(default)]
    guard: killswitch::PreviousGuard,
}
fn location() -> PathBuf {
    PathBuf::from(env_or("PROKOP_BACKUP_DIR", "/etc/prokop-backups")).join("import")
}
fn config(name: &str) -> PathBuf {
    Path::new(&config_file()).with_file_name(name)
}
fn service(name: &str, op: &str) -> bool {
    let path = format!("/etc/init.d/{name}");
    if !executable(&path) {
        return !matches!(op, "enabled" | "running");
    }
    download::watch(
        command(&path, &[op])
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
        60,
        || {},
    ) == 0
}
fn persist(state: &Import) -> Outcome<()> {
    durable(
        location().join("pending.json"),
        serde_json::to_vec(state).map_err(|e| e.to_string())?,
        0o600,
    )
    .map_err(|e| e.to_string())
}
pub(super) fn pending() -> Outcome<Option<Import>> {
    let path = location().join("pending.json");
    if !path.try_exists().map_err(|e| e.to_string())? {
        return Ok(None);
    }
    serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?)
        .map(Some)
        .map_err(|_| "Cannot read pending migration metadata".into())
}
impl Source {
    fn name(self) -> &'static str {
        match self {
            Self::Forkop => "forkop",
            Self::Podkop => "podkop-plus",
        }
    }
    fn file(self) -> PathBuf {
        match self {
            Self::Podkop if !config(self.name()).exists() => config("podkop_plus"),
            _ => config(self.name()),
        }
    }
    pub(super) fn detect(job: &Action<'_>, confirmed: bool) -> Outcome<Option<Self>> {
        let mut source = None;
        for item in [Self::Forkop, Self::Podkop] {
            if !item.file().exists() && !job.installed(item.name()) {
                continue;
            }
            if source.is_some() {
                return Err(
                    "Multiple source configurations detected. Select one before importing".into(),
                );
            }
            if !confirmed
                && !confirm(&format!(
                    "Import {} configuration and remove its packages after validation?",
                    item.name()
                ))
            {
                return Err("Import requires --confirm-legacy-migration".into());
            }
            if uci::pending(item.name(), "PROKOP_UPGRADE_UCI_SAVEDIR")
                || uci::pending("rpcd", "PROKOP_UPGRADE_UCI_SAVEDIR")
            {
                return Err("Commit pending source and rpcd changes before import".into());
            }
            source = Some(item)
        }
        Ok(source)
    }
    pub(super) fn prepare(self, job: &Action<'_>) -> Outcome<Import> {
        let dir = location();
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|e| e.to_string())?;
        if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir())
            || dir.canonicalize().ok().as_ref() != Some(&dir)
        {
            return Err("Unsafe migration backup directory".into());
        }
        let original = fs::read(self.file()).map_err(|e| e.to_string())?;
        let valid = prokop_uci::Package::parse("prokop", &original)
            .is_some_and(|db| !db.rows(None).is_empty());
        if !valid {
            return Err("Source configuration is missing or invalid".into());
        }
        let backup = dir.join(self.name());
        if backup.exists() && fs::read(&backup).ok().as_ref() != Some(&original) {
            return Err(format!(
                "A different import backup exists in {}",
                dir.display()
            ));
        }
        durable(backup, &original, 0o600).map_err(|e| e.to_string())?;
        let state = Import {
            source: self,
            enabled: service(self.name(), "enabled"),
            running: service(self.name(), "running"),
            removing: false,
            guard: match self {
                Self::Forkop => killswitch::PreviousGuard::capture().map_err(|e| e.to_string())?,
                Self::Podkop => Default::default(),
            },
            ru: job.installed(&format!("luci-i18n-{}-ru", self.name())),
        };
        persist(&state)?;
        Ok(state)
    }
}
fn copy_missing(src: &Path, dest: &Path, depth: u8) -> io::Result<()> {
    if depth > 24 {
        return Err(io::Error::other("Excessive import directory nesting"));
    }
    let md = match fs::symlink_metadata(src) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        meta => meta?,
    };
    if md.is_symlink() {
        return Ok(());
    }
    if md.is_dir() {
        if !dest.try_exists()? {
            fs::DirBuilder::new().mode(0o700).create(dest)?
        }
        if !fs::symlink_metadata(dest)?.is_dir() {
            return Err(io::Error::other("Unsafe import destination"));
        }
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            if depth == 0
                && matches!(
                    entry.file_name().to_str(),
                    Some(
                        "killswitch"
                            | "vpn-guard"
                            | "opkg-package-set-recovery"
                            | "subscription-cache"
                            | "import"
                    )
                )
            {
                continue;
            }
            copy_missing(&entry.path(), &dest.join(entry.file_name()), depth + 1)?;
        }
    } else if md.is_file() && fs::symlink_metadata(dest).is_err() {
        let mut input = fs::File::open(src)?;
        let mut target = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dest)?;
        if let Err(e) = io::copy(&mut input, &mut target).and_then(|_| target.sync_all()) {
            remove_file(dest);
            return Err(e);
        }
    }
    Ok(())
}

impl Import {
    pub(super) fn pause(&self) -> Outcome<()> {
        let name = self.source.name();
        if !service(name, "stop") {
            return Err(format!("Could not stop {name}"));
        }
        let bin = format!("/usr/bin/{name}");
        if executable(&bin) && !quiet(&bin, &["dnsmasq_restore"]) {
            self.resume();
            return Err(format!("Could not restore DNS from {name}"));
        }
        Ok(())
    }
    pub(super) fn apply(&self, job: &Action<'_>) -> Outcome<()> {
        let input = fs::read(location().join(self.source.name())).map_err(|e| e.to_string())?;
        let dir = PathBuf::from(job.path("import"));
        fs::create_dir(&dir).map_err(|e| e.to_string())?;
        let candidate = dir.join("prokop");
        durable(&candidate, input, 0o600).map_err(|e| e.to_string())?;
        let op = match self.source {
            Source::Forkop => "migrate",
            Source::Podkop => "migrate-podkop",
        };
        if !silent(
            job.router
                .module("config/migration", &[op])
                .env("PROKOP_UCI_CONFIG_DIR", &dir)
                .env("PROKOP_CONFIG_FILE", &candidate)
                .env("PROKOP_CONFIG", &candidate)
                .env("PROKOP_RUNTIME_STATE_DIR", &dir),
        ) {
            return Err("Configuration import failed, source preserved".into());
        }
        if matches!(self.source, Source::Forkop) {
            for (from, to) in [
                ("/etc/forkop", "/etc/prokop"),
                ("/etc/forkop-backups", "/etc/prokop-backups"),
            ] {
                copy_missing(Path::new(from), Path::new(to), 0).map_err(|e| e.to_string())?;
            }
        }
        durable(
            config_file(),
            fs::read(candidate).map_err(|e| e.to_string())?,
            0o600,
        )
        .map_err(|e| e.to_string())?;
        fs::set_permissions(config_file(), fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())
    }
    fn grants(&self, job: &Action<'_>) -> Result<()> {
        if !matches!(self.source, Source::Forkop) || !config("rpcd").exists() {
            return Ok(());
        }
        require(!uci::pending("rpcd", "PROKOP_UPGRADE_UCI_SAVEDIR"))?;
        let mut db = job.router.cursor()?;
        require(db.load("rpcd"))?;
        let mut changed = false;
        for row in db.rows("rpcd", Some("login")) {
            for key in ["read", "write"] {
                let mut groups = vec![];
                let mut replace = false;
                for value in uci::words(&row[key]) {
                    let mapped = match value.as_str() {
                        "luci-app-forkop" => "luci-app-prokop",
                        "luci-app-forkop-admin" => "luci-app-prokop-admin",
                        _ => &value,
                    };
                    replace |= value != mapped;
                    if !groups.iter().any(|g| g == mapped) {
                        groups.push(mapped.to_string());
                    }
                }
                if replace {
                    require(db.set(&format!("rpcd.{}.{key}", row.s(".name")), json!(groups))?)?;
                    changed = true;
                }
            }
        }
        require(!changed || db.commit("rpcd"))
    }
    pub(super) fn finalize(&mut self, job: &Action<'_>) -> Outcome<()> {
        let name = self.source.name();
        self.grants(job)
            .map_err(|_| "Could not migrate LuCI grants")?;
        if !service(name, "disable") {
            return Err(format!("Could not disable {name}"));
        }
        self.removing = true;
        persist(self)?;
        if matches!(self.source, Source::Forkop) {
            for unit in ["forkop-killswitch", "forkop-torrserver-direct"] {
                if !service(unit, "stop") || !service(unit, "disable") {
                    return Err(format!("Could not stop {unit} before removal"));
                }
            }
            singbox::service::transfer_unit().map_err(|e| e.to_string())?;
            self.guard
                .before_removal(job.installed(name))
                .map_err(|e| e.to_string())?;
        }
        let remove = [
            format!("luci-i18n-{name}-ru"),
            format!("luci-app-{name}"),
            name.into(),
        ];
        let mut cmd = if job.apk {
            command("apk", &["del"])
        } else {
            command("opkg", &["remove"])
        };
        if job.offline && job.apk {
            cmd.arg("--no-network");
        }
        let names: Vec<_> = remove.iter().filter(|pkg| job.installed(pkg)).collect();
        let removed = names.is_empty()
            || (live(cmd.args(&names)) && names.iter().all(|pkg| !job.installed(pkg)));
        if matches!(self.source, Source::Forkop) {
            self.guard.after_removal().map_err(|e| e.to_string())?;
        }
        if !removed {
            return Err(format!(
                "Could not remove {name}. Rerun the installer to resume"
            ));
        }
        if matches!(self.source, Source::Forkop) {
            for service in ["forkop-killswitch", "forkop-torrserver-direct"] {
                quiet(
                    "ubus",
                    &[
                        "call",
                        "service",
                        "delete",
                        &json!({"name":service}).to_string(),
                    ],
                );
            }
            for table in [
                "ForkopTable",
                "ForkopTableDpiGuard",
                "ForkopConfigRestore",
                "ForkopConfigRestoreDpiGuard",
                "ForkopAutotuneProbe",
                "ForkopAutotuneVerify",
                "ForkopTorrServerDirect",
            ] {
                quiet("nft", &["delete", "table", "inet", table]);
            }
            if !job.ok("service/package", &["legacy-cleanup"]) {
                return Err("Failed to clean previous routing state".into());
            }
        }
        // Preserve a file edited during the import rather than silently losing it.
        let src = self.source.file();
        if fs::symlink_metadata(&src).is_ok_and(|m| m.is_file())
            && matches!((fs::read(&src),fs::read(location().join(name))), (Ok(current),Ok(saved)) if current == saved)
        {
            fs::remove_file(src).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    pub(super) fn finish(&self) -> Outcome<()> {
        fs::remove_file(location().join("pending.json")).map_err(|e| e.to_string())
    }
    pub(super) fn resume(&self) {
        if pending()
            .ok()
            .flatten()
            .is_some_and(|state| !state.removing)
        {
            if self.enabled {
                service(self.source.name(), "enable");
            }
            if self.running {
                service(self.source.name(), "start");
            }
        }
    }
}
