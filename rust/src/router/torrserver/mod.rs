//! TorrServer management. Installation ownership and the process that owns
//! the API socket are separate checks. Never write settings to a foreign server.
mod procs;
mod service;
mod settings;
use super::*;
pub(super) use procs::direct;

const RELEASE: &str = "YouROK/TorrServer";
const PORT: u16 = 8090;

pub(super) struct Server {
    pub(super) dir: String,
    pub(super) bin: String,
    pub(super) marker: String,
    pub(super) data: String,
    stamp: String,
    accounts: String,
    proc_dir: String,
    pub(super) init: String,
}
impl Server {
    pub(super) fn apply_now(&self, router: &Router, a: &str) -> Result<()> {
        let status = self.status(router, false);
        let v = status.s("version");
        require(
            status.on("installed")
                && !status.on("foreign")
                && self.wait_running(router, decimal(a).unwrap_or(1).max(1), &v),
        )?;
        settings::apply(router)?;
        replace(Path::new(&self.stamp), format!("{v}\n").as_bytes(), 0o644)?;
        Ok(())
    }
    pub(super) fn new() -> Self {
        let dir = env_or("PROKOP_TORRSERVER_DIR", "/opt/torrserver");
        Self {
            bin: format!("{dir}/torrserver"),
            marker: format!("{dir}/prokop-managed.json"),
            data: format!("{dir}/data"),
            stamp: format!("{dir}/prokop-settings-applied"),
            accounts: format!("{dir}/data/accs.db"),
            proc_dir: env_or("PROKOP_PROC_DIR", "/proc"),
            init: env_or("PROKOP_TORRSERVER_INIT", "/etc/init.d/prokop-torrserver"),
            dir,
        }
    }
    fn paths(&self) -> Value {
        json!({"dir":self.dir,"bin":self.bin,"data_dir":self.data,"marker":self.marker,"init":self.init,"settings_stamp":self.stamp,"accounts":self.accounts})
    }
    pub(super) fn managed(&self, verify: bool) -> Option<Value> {
        let marker = read_json(&self.marker);
        let (version, hash) = (marker["version"].as_str()?, marker["sha256"].as_str()?);
        let meta = fs::symlink_metadata(&self.bin).ok()?;
        if !valid_version(version)
            || !valid_sha(hash)
            || !meta.is_file()
            || meta.len() != marker["size"].as_u64()?
        {
            return None;
        }
        if verify
            && output("sha256sum", &[&self.bin])
                .split_ascii_whitespace()
                .next()
                != Some(hash)
        {
            return None;
        }
        Some(marker)
    }
    pub(super) fn write_marker(&self, v: &str, hash: &str, path: &str) -> Result<()> {
        let meta = fs::symlink_metadata(path)?;
        require(meta.is_file() && valid_version(v) && valid_sha(hash))?;
        let data = json!({"version":v,"sha256":hash,"size":meta.len(),"source":RELEASE});
        replace(
            Path::new(&self.marker),
            format!("{}\n", json_text(&data)).as_bytes(),
            0o644,
        )?;
        Ok(())
    }
    pub(super) fn status(&self, router: &Router, card: bool) -> Value {
        let found = self.processes();
        let marker = self.managed(false);
        let installed = marker.is_some();
        let pid = found
            .own
            .first()
            .filter(|_| installed)
            .map_or("", String::as_str);
        let mut value = json!({"installed":i32::from(installed),"version":marker.unwrap_or_default().s("version"),
            "running":i32::from(!pid.is_empty()),"pid":pid,
            "foreign":i32::from(found.other||(!installed && fs::symlink_metadata(&self.bin).is_ok())),
            "port":PORT.to_string(),"dir":self.dir,"recommended_cache_mib":settings::recommended_mib()});
        if card {
            value["direct"] = self.direct_status(router, &found);
        }
        value
    }
    pub(super) fn wait_running(&self, router: &Router, seconds: u64, version: &str) -> bool {
        for _ in 0..seconds {
            let pids = self.processes().own;
            if !pids.is_empty()
                && self.listening(&pids)
                && settings::request(router, None).is_ok_and(|s| s.trim() == version)
            {
                return true;
            }
            pause();
        }
        false
    }
}
fn valid_version(v: &str) -> bool {
    v.len() <= 64
        && v.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && v.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
}
fn valid_sha(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
pub(super) fn version_key(v: &str) -> &str {
    let key = v.trim_start_matches(|c: char| !c.is_ascii_digit());
    if key
        .split('.')
        .all(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
    {
        key
    } else {
        ""
    }
}
pub(super) fn asset_arch(distrib: &str, machine: &str) -> &'static str {
    let (d, m) = (distrib.to_ascii_lowercase(), machine.to_ascii_lowercase());
    let family = if d.is_empty() {
        m.as_str()
    } else {
        d.split('_').next().unwrap_or_default()
    };
    match family {
        "aarch64" | "arm64" => "arm64",
        "x86" | "x86_64" | "amd64" => "amd64",
        "i386" | "i486" | "i586" | "i686" => "386",
        "mipsel" => "mipsle",
        "mips" => "mips",
        "mips64el" => "mips64le",
        "mips64" => "mips64",
        "riscv64" => "riscv64",
        x if x == "arm" || x.starts_with("armv") => {
            let cpu = m
                .strip_prefix("armv")
                .unwrap_or("")
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap_or("");
            if d.contains("_cortex-a") || (d.is_empty() && decimal(cpu).is_some_and(|n| n >= 7)) {
                "arm7"
            } else {
                "arm5"
            }
        }
        _ => "",
    }
}
pub(super) fn select(doc: &Value, arch: &str) -> Option<Value> {
    let v = doc["tag_name"].as_str()?;
    if !valid_version(v) || doc.on("draft") || doc.on("prerelease") {
        return None;
    }
    let name = format!("TorrServer-linux-{arch}");
    let asset = doc.items("assets").iter().find(|a| a["name"] == name)?;
    let url = asset["browser_download_url"].as_str()?;
    let digest = asset["digest"].as_str()?.to_ascii_lowercase();
    let hash = digest.strip_prefix("sha256:")?;
    let size = asset["size"].as_u64()?;
    if !url.starts_with(&format!("https://github.com/{RELEASE}/releases/download/"))
        || url.chars().any(char::is_control)
        || !valid_sha(hash)
        || size == 0
    {
        return None;
    }
    Some(
        json!({"version":v,"name":name,"url":url,"sha256":hash,"size":size,"release_url":doc.s("html_url")}),
    )
}
pub(super) fn binary_version(path: &str) -> Result<String> {
    let value = output(path, &["--version"]);
    let version = value
        .trim()
        .strip_prefix("TorrServer ")
        .filter(|s| valid_version(s))
        .ok_or_else(failed)?;
    Ok(version.to_owned())
}
pub(super) fn manager(router: &Router, args: &[&str]) -> Result<u8> {
    let s = Server::new();
    let (mode, a, b) = (arg(args, 0), arg(args, 1), arg(args, 2));
    match mode {
        "status" | "" | "card-status" => {
            println!("{}", json_text(&s.status(router, mode == "card-status")))
        }
        "managed" | "managed-quick" => require(s.managed(mode == "managed").is_some())?,
        "asset-arch" => {
            let arch = asset_arch(a, b);
            require(!arch.is_empty())?;
            println!("{arch}")
        }
        "select-asset" => println!(
            "{}",
            json_text(&select(&input_json(), a).ok_or_else(failed)?)
        ),
        "version-key" => println!("{}", version_key(a)),
        "binary-version" => {
            println!("{}", binary_version(field_or(args, 1, &s.bin))?)
        }
        "recommended-settings" => println!("{}", json_text(&settings::recommended())),
        "apply-recommended" => println!("{}", json_text(&settings::apply(router)?)),
        "apply-recommended-now" => {
            s.apply_now(router, a)?;
            println!("applied");
        }
        "write-marker" => s.write_marker(a, b, field_or(args, 3, &s.bin))?,
        "wait-running" => require(s.wait_running(router, decimal(a).unwrap_or(20), b))?,
        "service-plan" => s.service_plan(router, a == "procd").inspect_err(|e| {
            let reason = if e.1.is_empty() {
                "service preparation failed"
            } else {
                &e.1
            };
            log("error", &format!("TorrServer was not started: {reason}"));
        })?,
        "service-changed" => require(s.service_changed(router)?)?,
        "direct-enabled" => require(router.settings()?.on("torrserver_direct_enabled"))?,
        "prepare-auth" => println!("{}", s.prepare_auth(router)?),
        "memlimit-mib" => println!("{}", s.memlimit().ok_or_else(failed)?),
        "disk-cache-dirs" => {
            for d in s.disk_cache_dirs() {
                println!("{d}")
            }
        }
        "paths" => println!("{}", json_text(&s.paths())),
        _ => return Ok(1),
    }
    Ok(0)
}
