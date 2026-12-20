//! Decide the service identity on every publish, including rollback. Only
//! Prokop's caches may gain group read/search bits. Never follow symlinks
//! or grant permissions through a ".." component or a hard-linked file.
use super::*;
use std::collections::{BTreeSet, HashSet};
use std::os::unix::fs::{chown, MetadataExt};
use std::path::Component;

#[derive(Copy, Clone, Eq, PartialEq)]
struct Ids {
    uid: u32,
    gid: u32,
}

fn account(passwd: &str, user: &str) -> Option<Ids> {
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        if fields.next()? != user {
            return None;
        }
        fields.next()?;
        Some(Ids {
            uid: fields.next()?.parse().ok()?,
            gid: fields.next()?.parse().ok()?,
        })
    })
}

fn ensure_user(user: &str) -> Option<Ids> {
    let path = env_or("PROKOP_PASSWD_FILE", "/etc/passwd");
    let passwd = read(&path);
    let entry = account(&passwd, user).or_else(|| {
        let groups = read(env_or("PROKOP_GROUP_FILE", "/etc/group"));
        let used: HashSet<u32> = passwd.lines().chain(groups.lines())
            .filter_map(|l| l.split(':').nth(2)?.parse().ok()).collect();
        let id = (65536..=69632).find(|i| !used.contains(i))?.to_string();
        let functions = env_or("PROKOP_FUNCTIONS_SH", "/lib/functions.sh");
        // OpenWrt's user_add/group_add are shell functions, not executables.
        quiet("sh", &["-c", r#". "$1" && group_add "$2" "$3" && user_add "$2" "$3" "$3" "Prokop sing-box" /var/run/prokop /bin/false"#, "sh", &functions, user, &id]);
        account(&read(path), user)
    })?;
    (entry.uid != 0 && entry.gid != 0).then_some(entry)
}

fn write_if_changed(path: &Path, data: &str, mode: u32) -> io::Result<()> {
    if fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.mode() & 0o7777 == mode)
        && read(path) == data
    {
        return Ok(());
    }
    replace(path, data.as_bytes(), mode)
}

fn install_capabilities() -> io::Result<()> {
    let caps = ["CAP_NET_ADMIN", "CAP_NET_BIND_SERVICE", "CAP_NET_RAW"];
    let mut sets = json!({});
    for name in [
        "bounding",
        "effective",
        "ambient",
        "permitted",
        "inheritable",
    ] {
        sets[name] = json!(caps);
    }
    let path = env_or(
        "PROKOP_SING_BOX_CAPABILITIES_FILE",
        "/etc/capabilities/prokop-sing-box.json",
    );
    write_if_changed(Path::new(&path), &format!("{}\n", json_text(&sets)), 0o644)
}

fn needs_root(cfg: &Value) -> bool {
    ["inbounds", "endpoints", "outbounds"]
        .iter()
        .flat_map(|key| cfg.items(key))
        .any(|v| matches!(v.s("type").as_str(), "tun" | "wireguard" | "tailscale"))
}

fn named_paths<'a>(value: &'a Value, key: &str, paths: &mut BTreeSet<&'a Path>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if k != "experimental" {
                    named_paths(v, k, paths);
                }
            }
        }
        Value::Array(list) => {
            for v in list {
                named_paths(v, key, paths);
            }
        }
        Value::String(path) if key.ends_with("path") && path.starts_with('/') => {
            paths.insert(Path::new(path));
        }
        _ => (),
    }
}

struct Access {
    ids: Ids,
    roots: Vec<PathBuf>,
    simulated: String,
    owners: BTreeMap<PathBuf, Ids>,
}

impl Access {
    fn new(ids: Ids) -> Self {
        let tmp = env_or("TMP_SING_BOX_FOLDER", "/tmp/sing-box");
        let roots = [
            env_or("PROKOP_RULESET_CACHE_DIR", "/etc/prokop/ruleset-cache"),
            env_or("PROKOP_PERSISTENT_LIST_CACHE_DIR", "/etc/prokop/list-cache"),
            env_or(
                "PROKOP_RULESET_RUNTIME_CACHE_DIR",
                &format!("{tmp}/ruleset-cache"),
            ),
            env_or("TMP_RULESET_FOLDER", &format!("{tmp}/rulesets")),
            runtime_file("PROKOP_SING_BOX_PROVIDER_DIR", "sing-box-providers"),
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect();
        let simulated = env_or("PROKOP_SING_BOX_USER_TEST_CHOWN_LOG", "");
        let mut owners = BTreeMap::new();
        if !simulated.is_empty() {
            for line in read(&simulated).lines() {
                if let Some((path, pair)) = line.rsplit_once(' ') {
                    if let Some(ids) = account(&format!("test:x:{pair}"), "test") {
                        owners.insert(PathBuf::from(path), ids);
                    }
                }
            }
        }
        Self {
            ids,
            roots,
            simulated,
            owners,
        }
    }
    fn owner(&self, path: &Path, meta: &fs::Metadata) -> Ids {
        self.owners.get(path).copied().unwrap_or(Ids {
            uid: meta.uid(),
            gid: meta.gid(),
        })
    }
    fn apply(&mut self, path: &Path, meta: &fs::Metadata, ids: Ids, mode: u32) -> io::Result<()> {
        if meta.is_file() && meta.nlink() != 1 {
            return Err(io::Error::other("linked file"));
        }
        let changed = self.owner(path, meta) != ids;
        if changed {
            if self.simulated.is_empty() {
                chown(path, Some(ids.uid), Some(ids.gid))?;
            } else {
                let mut log = OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(&self.simulated)?;
                writeln!(log, "{} {}:{}", path.display(), ids.uid, ids.gid)?;
                self.owners.insert(path.to_owned(), ids);
            }
        }
        if changed || meta.mode() & 0o7777 != mode {
            fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
        }
        Ok(())
    }
    fn grant(
        &mut self,
        path: &Path,
        meta: &fs::Metadata,
        root: Option<&Path>,
        bit: u32,
    ) -> io::Result<()> {
        let owner = self.owner(path, meta);
        let shift = if owner.uid == self.ids.uid {
            6
        } else if owner.gid == self.ids.gid {
            3
        } else {
            0
        };
        if meta.mode() & (bit << shift) != 0 {
            return Ok(());
        }
        if !root.is_some_and(|r| path.starts_with(r)) || shift == 6 {
            return Err(io::Error::other("not a managed cache"));
        }
        self.apply(
            path,
            meta,
            Ids {
                uid: owner.uid,
                gid: self.ids.gid,
            },
            (meta.mode() & 0o7777) | (bit << 3),
        )
    }
    fn reach(&mut self, path: &Path, root: Option<&Path>, create: bool) -> io::Result<()> {
        if !path.is_absolute()
            || path.file_name().is_none()
            || path.components().any(|c| c == Component::ParentDir)
        {
            return Err(io::Error::other("unsafe path"));
        }
        let dirs: Vec<_> = path.ancestors().skip(1).collect();
        for dir in dirs.into_iter().rev() {
            let meta = match fs::symlink_metadata(dir) {
                Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
                    fs::create_dir(dir)?;
                    fs::symlink_metadata(dir)?
                }
                result => result?,
            };
            if !meta.is_dir() {
                return Err(io::Error::other("unsafe directory"));
            }
            self.grant(dir, &meta, root, 1)?;
        }
        Ok(())
    }
    fn grant_read(&mut self, path: &Path) -> io::Result<()> {
        let meta = match fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            result => result?,
        };
        if !meta.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        let root = self
            .roots
            .iter()
            .find(|r| path.starts_with(r) && path != *r)
            .cloned();
        self.reach(path, root.as_deref(), false)?;
        self.grant(path, &meta, root.as_deref(), 4)
    }
    fn hand_over(&mut self, path: &Path, create: bool, directory: bool) -> io::Result<()> {
        self.reach(path, None, create)?;
        let meta = match fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
                if directory {
                    fs::create_dir(path)?;
                } else {
                    OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(path)?;
                }
                fs::symlink_metadata(path)?
            }
            result => result?,
        };
        if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
            return Err(io::Error::other("bad service file type"));
        }
        self.apply(path, &meta, self.ids, if directory { 0o750 } else { 0o600 })
    }
}

fn requested(db: &mut uci::Cursor) -> Result<bool> {
    let value = db.get(&format!(
        "{}.settings.sing_box_unprivileged",
        uci::package()
    ))?;
    Ok(matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "true" | "yes" | "on" | "1"
    ))
}

fn status_path() -> String {
    runtime_file("PROKOP_SING_BOX_USER_STATUS_FILE", "sing-box-user.json")
}

pub(super) fn status(router: &Router) -> Result<Value> {
    let status = read_json(status_path());
    let on = if status.is_object() {
        status["requested"] == true
    } else {
        requested(&mut router.cursor()?)?
    };
    Ok(json!({"requested":on, "active":status["active"]==true, "reason":status.s("reason")}))
}

struct Denied(&'static str, String);
fn enable(
    db: &mut uci::Cursor,
    path: &Path,
    user: &str,
    decision: &Path,
) -> std::result::Result<(), Denied> {
    let script = read(env_or(
        "PROKOP_SING_BOX_INIT_SCRIPT",
        "/etc/init.d/sing-box",
    ));
    if !script.contains(&env_or(
        "SB_MANAGED_SERVICE_MARKER",
        "Prokop managed sing-box service for binary variants",
    )) {
        return Err(Denied("service_script","the sing-box package's own service script cannot run sing-box as another user with network capabilities".into()));
    }
    if !Path::new(&env_or("PROKOP_UJAIL_BIN", "/sbin/ujail")).exists() {
        return Err(Denied("no_ujail","procd cannot grant capabilities on this firmware (no /sbin/ujail, package procd-ujail)".into()));
    }
    let config_error = || {
        Denied(
            "config_file",
            "the sing-box configuration could not be handed to the user".into(),
        )
    };
    let cfg = read_json(path);
    if !cfg.is_object() {
        return Err(config_error());
    }
    if needs_root(&cfg) {
        return Err(Denied("unsupported_config","the configuration has a tun inbound, a WireGuard or a Tailscale endpoint, which need root".into()));
    }
    install_capabilities().map_err(|_| {
        Denied(
            "capabilities_file",
            "the capabilities file could not be written".into(),
        )
    })?;
    let ids = ensure_user(user).ok_or_else(|| {
        Denied(
            "user",
            format!("the system user {user} could not be created"),
        )
    })?;
    let mut access = Access::new(ids);
    let mut paths = BTreeSet::new();
    named_paths(&cfg, "", &mut paths);
    for named in paths {
        access.grant_read(named).map_err(|_| {
            Denied(
                "path_unreadable",
                format!(
                    "a file the configuration names is not readable by the user ({})",
                    named.display()
                ),
            )
        })?;
    }
    let cache = &cfg["experimental"]["cache_file"];
    if cache["enabled"] == true && !cache.s("path").is_empty() {
        access
            .hand_over(Path::new(&cache.s("path")), true, false)
            .map_err(|_| {
                Denied(
                    "cache_file",
                    "the sing-box cache file could not be handed to the user".into(),
                )
            })?;
    }
    let work_error = || {
        Denied(
            "workdir",
            "the sing-box working directory could not be handed to the user".into(),
        )
    };
    let work = db.get("sing-box.main.workdir").map_err(|_| work_error())?;
    let work = if work.trim().is_empty() {
        "/usr/share/sing-box"
    } else {
        work.trim()
    };
    access
        .hand_over(Path::new(work), true, true)
        .map_err(|_| work_error())?;
    // Give access to secrets only once every other check has succeeded.
    access
        .hand_over(path, false, false)
        .map_err(|_| config_error())?;
    write_if_changed(decision, &format!("{user}\n"), 0o600).map_err(|_| config_error())
}

pub(super) fn published(router: &Router, path: &str, runtime: bool) {
    if let Err(error) = prepare(router, path, runtime) {
        remove_file(decision_file());
        log(
            "error",
            &format!(
                "Cannot decide the sing-box user: {}. Check the service configuration",
                error.1
            ),
        );
    }
}

fn decision_file() -> PathBuf {
    PathBuf::from(env_or(
        "PROKOP_SING_BOX_USER_DECISION_FILE",
        "/var/run/prokop/sing-box-user",
    ))
}

pub(super) fn prepare(router: &Router, path: &str, runtime: bool) -> Result<bool> {
    let decision = decision_file();
    let user = env_or("PROKOP_SING_BOX_USER", "prokop-sb");
    let mut db = router.cursor()?;
    if !runtime && db.get(&format!("{}.settings.config_path", uci::package()))? != path {
        return Ok(false);
    }
    let on = requested(&mut db)?;
    let previous = read_json(status_path());
    let result = on.then(|| enable(&mut db, Path::new(path), &user, &decision));
    let active = matches!(result, Some(Ok(())));
    if !active {
        if let Err(error) = fs::remove_file(&decision) {
            if error.kind() != io::ErrorKind::NotFound {
                return Err(error.into());
            }
        }
    }
    let reason = match result {
        Some(Err(Denied(reason, detail))) => {
            if previous["reason"] != reason {
                log(
                    "warn",
                    &format!(
                        "sing-box runs as root although Settings ask for its own user: {detail}"
                    ),
                );
            }
            reason
        }
        _ => {
            if active && previous["active"] != true {
                log(
                    "info",
                    &format!("sing-box runs as the user {user} with network capabilities only"),
                );
            }
            ""
        }
    };
    let status = json!({"requested":on,"active":active,"reason":reason,"user":user});
    if previous != status {
        let _ = private_json(status_path(), &status);
    }
    Ok(active)
}
