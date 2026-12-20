use super::*;
use std::os::unix::fs::MetadataExt;
use std::time::{Duration, Instant};

fn signature(path: &str) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    Some(format!(
        "{}:{}:{}:{}",
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.ctime()
    ))
}
fn manifest(text: &str) -> Option<&'static str> {
    ["sing-box-extended", "sing-box-tiny", "sing-box"]
        .into_iter()
        .find(|name| {
            text.lines()
                .any(|line| line.split_ascii_whitespace().next() == Some(*name))
        })
}
fn query() -> String {
    manifest(&output("apk", &["list", "--installed", "--manifest"]))
        .or_else(|| manifest(&output("opkg", &["list-installed"])))
        .unwrap_or_default()
        .into()
}

#[derive(Default)]
struct Version {
    version: String,
    tags: String,
}
impl Version {
    fn cached(path: &Path, key: &str) -> Option<Self> {
        let raw = read(path);
        if let Ok(cache) = serde_json::from_str::<Value>(&raw) {
            if cache["signature"] != key {
                return None;
            }
            if cache["success"] == true && !cache.s("version").is_empty() {
                return Some(Self {
                    version: cache.s("version"),
                    tags: cache.s("tags"),
                });
            }
            let checked = cache.number("checked_at", 0);
            let ttl = number_env("PROKOP_UI_SING_BOX_VERSION_PROBE_FAILURE_TTL_SECONDS", 30);
            if cache["success"] == false
                && checked > 0
                && (0..ttl).contains(&((seconds() - checked) as u64))
            {
                return Some(Self::default());
            }
        } else {
            let mut lines = raw.lines();
            if lines.next() == Some(key) {
                let old = lines.next().unwrap_or_default();
                if old.contains("extended") {
                    return Some(Self {
                        version: old.into(),
                        ..Self::default()
                    });
                }
            }
        }
        None
    }
    fn probe(bin: &str, path: &Path) -> io::Result<Self> {
        let secs = number_env("PROKOP_UI_SING_BOX_VERSION_PROBE_TIMEOUT_SECONDS", 1).max(1);
        let dest = format!("{}.{}.out", path.display(), my_pid());
        let output = OpenOptions::new()
            .mode(0o600)
            .create_new(true)
            .write(true)
            .open(&dest)?;
        let tmp = Temp(dest);
        let mut child = command(bin, &["version"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(output)
            .spawn()?;
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(_)) => return Ok(Self::default()),
                Ok(None) if start.elapsed().as_secs() < secs => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(Self::default());
                }
            }
        }
        let text = read(&tmp.0);
        let version = text
            .lines()
            .next()
            .and_then(|s| s.split_ascii_whitespace().next_back())
            .unwrap_or_default()
            .to_string();
        let tags = text
            .lines()
            .find_map(|s| s.strip_prefix("Tags:"))
            .unwrap_or_default()
            .trim()
            .to_string();
        Ok(Self { version, tags })
    }
    fn tailscale(&self) -> bool {
        self.tags
            .split([',', ' ', '\t'])
            .any(|s| s.rsplit(':').next() == Some("with_tailscale"))
    }
}

impl Ui<'_> {
    fn package(&self, bin_key: &str) -> String {
        let apk = signature(&env_or("PROKOP_UI_APK_DB_FILE", "/lib/apk/db/installed"));
        let opkg = signature(&env_or(
            "PROKOP_UI_OPKG_STATUS_FILE",
            "/usr/lib/opkg/status",
        ));
        if apk.is_none() && opkg.is_none() {
            return query();
        }
        let key = format!(
            "{bin_key}|{}|{}",
            apk.as_deref().unwrap_or("-"),
            opkg.as_deref().unwrap_or("-")
        );
        let path = directory(
            "PROKOP_UI_SING_BOX_PACKAGE_CACHE_FILE",
            &self.root,
            "sing-box-package",
        );
        let cache = read_json(&path);
        if cache["key"] == key && cache["package"].is_string() {
            return cache.s("package");
        }
        let name = query();
        let _ = private_json(path, &json!({"key":key,"package":name}));
        name
    }
    fn version(&self, bin: &str, key: &str) -> Version {
        let path = directory(
            "PROKOP_UI_SING_BOX_VERSION_CACHE_FILE",
            &self.root,
            "sing-box-version",
        );
        if let Some(info) = Version::cached(&path, key) {
            return info;
        }
        let _ = fs::create_dir_all(&self.root);
        let dir = env_or(
            "PROKOP_UI_SING_BOX_VERSION_CACHE_LOCK_DIR",
            &format!("{}.lock", path.display()),
        );
        let owner = process::foreground_pid(self.router, UI).to_string();
        if !lock::acquire(&dir, &owner) {
            return Version::cached(&path, key).unwrap_or_default();
        }
        let result = Version::cached(&path, key).unwrap_or_else(|| {
            let info = Version::probe(bin, &path).unwrap_or_default();
            let _ = private_json(
                path,
                &json!({"signature":key,"success":!info.version.is_empty(),"version":info.version,
                "tags":info.tags,"checked_at":seconds()}),
            );
            info
        });
        lock::release(dir, &owner);
        result
    }
    pub(super) fn capabilities(&self, busy: bool) -> Value {
        let user = read_json(runtime_file(
            "PROKOP_SING_BOX_USER_STATUS_FILE",
            "sing-box-user.json",
        ));
        let (account, why) = if user["requested"] != true {
            ("off", String::new())
        } else if user["active"] == true {
            ("active", String::new())
        } else {
            ("root", user.s("reason"))
        };
        let installed = |k, d| executable(env_or(k, d)) as u8;
        let mut flags = json!({
            "sing_box_extended":0,"sing_box_tiny":0,"sing_box_compressed":0,"sing_box_tailscale":0,"sing_box_package":"",
            "zapret_installed":installed("ZAPRET_PROVIDER_NFQWS_BIN","/opt/zapret/nfq/nfqws"),
            "zapret2_installed":installed("ZAPRET2_PROVIDER_NFQWS2_BIN","/opt/zapret2/nfq2/nfqws2"),
            "byedpi_installed":installed("BYEDPI_BIN","/usr/bin/ciadpi"),
            "ujail_available":installed("PROKOP_UJAIL_BIN","/sbin/ujail"),
            "sing_box_user":account,"sing_box_user_reason":why
        });
        let bin = env_or("PROKOP_UI_SING_BOX_BIN_PATH", "/usr/bin/sing-box");
        if !executable(&bin) {
            return flags;
        }
        let Some(key) = signature(&bin) else {
            return flags;
        };
        let package = self.package(&key);
        let variant = if package.is_empty() {
            head(env_or(
                "PROKOP_UI_SING_BOX_VARIANT_STATE_FILE",
                "/etc/prokop/sing-box-variant",
            ))
        } else {
            package.trim_start_matches("sing-box-").to_owned()
        };
        flags["sing_box_package"] = package.clone().into();
        let (extended, tiny, compressed, tailscale) = match variant.as_str() {
            "extended-compressed" => (1, 0, 1, 1),
            "extended" => (1, 0, 0, 1),
            "tiny" => (0, 1, 0, 0),
            _ if busy => (0, 0, 0, package.is_empty() as u8),
            _ => {
                let info = self.version(&bin, &key);
                let extended = package.is_empty() && info.version.contains("extended");
                (extended as u8, 0, 0, (extended || info.tailscale()) as u8)
            }
        };
        flags["sing_box_extended"] = extended.into();
        flags["sing_box_tiny"] = tiny.into();
        flags["sing_box_compressed"] = compressed.into();
        flags["sing_box_tailscale"] = tailscale.into();
        flags
    }
}
