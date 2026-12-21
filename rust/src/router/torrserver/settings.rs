use super::*;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
const MIB: u64 = 1 << 20;
const MAX: u64 = 16 * MIB;

fn auth(router: &Router) -> Result<Option<(String, String)>> {
    let cfg = router.settings()?;
    if cfg.s("torrserver_auth_enabled").trim() != "1" {
        return Ok(None);
    }
    let (user, password) = (
        cfg.s("torrserver_auth_user"),
        cfg.s("torrserver_auth_password"),
    );
    require(
        (1..=64).contains(&user.len())
            && user
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._@-".contains(&c))
            && (1..=128).contains(&password.len())
            && !password.bytes().any(|c| c.is_ascii_control()),
    )
    .map_err(|_| invalid("TorrServer credentials are missing or invalid"))?;
    Ok(Some((user, password)))
}
impl Server {
    pub(super) fn prepare_auth(&self, router: &Router) -> Result<&'static str> {
        let credentials = auth(router)?;
        let path = Path::new(&self.accounts);
        let Some((user, password)) = credentials else {
            if let Err(e) = fs::remove_file(path) {
                if e.kind() != io::ErrorKind::NotFound {
                    return Err(e.into());
                }
            }
            return Ok("off");
        };
        let data = format!("{}\n", json_text(&json!({(user):password})));
        if let Ok(m) = fs::symlink_metadata(path) {
            if m.is_symlink() {
                fs::remove_file(path)?
            } else if m.is_file()
                && m.nlink() == 1
                && m.permissions().mode() & 0o7777 == 0o600
                && m.len() == data.len() as u64
                && read(path) == data
            {
                return Ok("on");
            }
        }
        // data/ belongs to the service uid. Do not follow the old staged
        // file or an administrator-supplied link when replacing accs.db.
        remove_file(format!("{}.prokop-new", self.accounts));
        replace(path, data.as_bytes(), 0o600)?;
        Ok("on")
    }
}
pub(super) fn request(router: &Router, body: Option<&str>) -> Result<String> {
    let curl = quiet("sh", &["-c", "command -v curl"]);
    let seconds = if body.is_some() { "10" } else { "3" };
    let mut cmd = if curl {
        command(
            "curl",
            &["-q", "-fsS", "--connect-timeout", "2", "-m", seconds],
        )
    } else {
        command("wget", &["-q", "-T", seconds, "-O", "-"])
    };
    let config;
    if let Some((user, password)) = auth(router)? {
        if curl {
            config = Temp::new()?;
            let value = format!("{user}:{password}")
                .replace('\\', "\\\\")
                .replace('"', "\\\"");
            checked_file(&config.0, format!("user = \"{value}\"\n"))?;
            cmd.args(["-K", &config.0]);
        } else {
            require(body.is_none())?;
        }
    }
    let data;
    let endpoint = if let Some(body) = body {
        data = Temp::new()?;
        checked_file(&data.0, body)?;
        if curl {
            cmd.arg("--data-binary").arg(format!("@{}", data.0));
        } else {
            cmd.arg(format!("--post-file={}", data.0));
        }
        "settings"
    } else {
        "echo"
    };
    let api = env_or("PROKOP_TORRSERVER_API_URL", "http://127.0.0.1:8090");
    capture(cmd.arg(format!("{api}/{endpoint}"))).ok_or_else(failed)
}
fn total() -> u64 {
    read(env_or("PROKOP_MEMINFO_PATH", "/proc/meminfo"))
        .lines()
        .find_map(|s| {
            decimal(
                s.strip_prefix("MemTotal:")?
                    .split_ascii_whitespace()
                    .next()?,
            )
        })
        .unwrap_or_default()
}
pub(super) fn recommended_mib() -> u64 {
    match total() {
        0 => 64,
        kib => (kib.saturating_add(65536) / 131072 * 16).clamp(32, 256),
    }
}
pub(super) fn recommended() -> Value {
    json!({"CacheSize":recommended_mib()*MIB, "ReaderReadAHead":95,"PreloadCache":50,
        "ConnectionsLimit":50,"TorrentDisconnectTimeout":30,"ResponsiveMode":true,
        "DisableUPNP":true,"EnableBonjour":false})
}
pub(super) fn apply(router: &Router) -> Result<Value> {
    let get = || -> Result<Value> {
        let data = request(router, Some("{\"action\":\"get\"}"))?;
        serde_json::from_str::<Value>(&data)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(failed)
    };
    let mut current = get()?;
    let wanted = recommended();
    let fields = wanted.as_object().ok_or_else(failed)?;
    let matches = |v: &Value| fields.iter().all(|(k, val)| &v[k] == val);
    // A settings write drops current streams. Skip it when the effective
    // values already match and keep unrelated keys from the server.
    if !matches(&current) {
        for (k, v) in fields {
            current[k] = v.clone()
        }
        request(
            router,
            Some(&json_text(&json!({"action":"set","sets":current}))),
        )?;
        require(matches(&get()?))?;
    }
    Ok(wanted)
}
fn limited(path: &str) -> Option<io::Take<fs::File>> {
    let m = fs::symlink_metadata(path).ok()?;
    if !m.is_file() || m.len() > MAX {
        return None;
    }
    Some(fs::File::open(path).ok()?.take(MAX))
}

// bbolt may retain previous settings in binary pages. Scan with a small
// overlap instead of loading an entire 16 MiB database on an OpenWrt box.
fn scan(path: &str, key: &str, mut visit: impl FnMut(&str)) {
    let Some(mut f) = limited(path) else { return };
    let mut buf = [0u8; 16384];
    let mut used = 0;
    while let Ok(n) = f.read(&mut buf[used..]) {
        if n == 0 {
            break;
        }
        let bytes = &buf[..used + n];
        for part in bytes.split(|b| *b == 0) {
            let block = String::from_utf8_lossy(part);
            for (i, _) in block.match_indices(key) {
                visit(block[i + key.len()..].trim_start_matches(' '));
            }
        }
        let end = used + n;
        used = end.min(512);
        buf.copy_within(end - used..end, 0);
    }
}
fn usable(path: &str) -> bool {
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    if rest.is_empty()
        || rest.starts_with('/')
        || !rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._@+/-".contains(&b))
        || rest.split('/').any(|s| matches!(s, "." | ".."))
    {
        return false;
    }
    let p = Path::new(path);
    let Ok(real) = p.canonicalize() else {
        return false;
    };
    p.is_dir()
        && ![
            "/proc", "/sys", "/dev", "/etc", "/rom", "/overlay", "/boot", "/tmp/run",
        ]
        .iter()
        .any(|base| p.starts_with(base) || real.starts_with(base))
        && real.parent().is_some()
}
impl Server {
    fn json_settings(&self) -> Value {
        limited(&format!("{}/settings.json", self.data))
            .and_then(|f| serde_json::from_reader::<_, Value>(f).ok())
            .unwrap_or_default()["BitTorr"]
            .take()
    }
    fn cache_size(&self) -> u64 {
        const DEFAULT: u64 = 64 * MIB;
        if let Some(n) = self.json_settings()["CacheSize"].as_i64() {
            return if n > 0 { n as u64 } else { DEFAULT };
        }
        let mut largest: Option<u64> = None;
        scan(&format!("{}/config.db", self.data), "\"CacheSize\":", |s| {
            let len = s.bytes().take(15).take_while(u8::is_ascii_digit).count();
            largest = largest.max(decimal(&s[..len]));
        });
        match largest {
            Some(0) => DEFAULT,
            Some(n) => n,
            None => (recommended_mib() * MIB).max(DEFAULT),
        }
    }
    pub(super) fn memlimit(&self) -> Option<u64> {
        let max = total() / 1024 * 3 / 4;
        let cache = self.cache_size().div_ceil(MIB);
        let mib = cache + (cache / 2).max(192);
        (mib <= max).then_some(mib)
    }
    pub(super) fn disk_cache_dirs(&self) -> Vec<String> {
        let mut dirs = Vec::new();
        let mut consider = |s: &str| {
            let path = s.trim_end_matches('/');
            if !dirs.iter().any(|p| p == path) && usable(path) {
                dirs.push(path.to_owned())
            }
        };
        if let Some(path) = self.json_settings()["TorrentsSavePath"].as_str() {
            consider(path)
        }
        scan(
            &format!("{}/config.db", self.data),
            "\"TorrentsSavePath\":",
            |s| {
                if let Some((path, _)) = s
                    .strip_prefix('"')
                    .and_then(|s| s.split_once('"'))
                    .filter(|(p, _)| p.len() <= 255)
                {
                    consider(path)
                }
            },
        );
        dirs
    }
}
