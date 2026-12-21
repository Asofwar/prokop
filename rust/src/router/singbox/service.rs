use super::*;

const INIT: &str = "/etc/init.d/sing-box";
use compat::SERVICE_MARKER as OLD;
const COMPRESSED: &str = "extended-compressed";

pub(in crate::router) fn variant_path() -> String {
    env_or("SB_VARIANT_STATE_FILE", "/etc/prokop/sing-box-variant")
}
pub(in crate::router) fn version_path() -> String {
    env_or("SB_VERSION_STATE_FILE", "/etc/prokop/sing-box-version")
}

fn marker(mode: &str, value: &str) -> Result<bool> {
    let path = if mode.contains("variant") {
        variant_path()
    } else {
        version_path()
    };
    if mode.starts_with("read-") {
        println!("{}", head(path));
        return Ok(true);
    }
    if mode.starts_with("clear-") || (value.is_empty() && mode.starts_with("restore-")) {
        remove_file(path);
        return Ok(true);
    }
    require(!value.is_empty())?;
    let path = Path::new(&path);
    ensure_parent(path)?;
    flush_as(path, format!("{value}\n").as_bytes(), 0o644, true)?;
    Ok(true)
}

pub(in crate::router) struct Binary<'a> {
    pub router: &'a Router,
    installed: std::cell::OnceCell<bool>,
}
impl<'a> Binary<'a> {
    pub fn new(router: &'a Router) -> Self {
        Self {
            router,
            installed: std::cell::OnceCell::new(),
        }
    }
    fn package(&self, name: &str) -> bool {
        self.router.check("core/packages", &["installed", name])
    }
    fn marked(&self, variant: &str) -> bool {
        head(variant_path()) == variant
            && (variant != COMPRESSED
                || !*self.installed.get_or_init(|| {
                    ["sing-box-extended", "sing-box-tiny", "sing-box"]
                        .iter()
                        .any(|name| self.package(name))
                }))
    }
    pub fn output(&self) -> String {
        capture(command("sing-box", &["version"]).stderr(Stdio::inherit())).unwrap_or_default()
    }
    pub fn version(&self) -> String {
        if which("sing-box").is_none() {
            String::new()
        } else if self.marked(COMPRESSED) {
            head(version_path())
        } else {
            parse_version(&self.output()).to_owned()
        }
    }
    pub fn extended(&self, value: &str) -> bool {
        if !value.is_empty() {
            return value.contains("extended");
        }
        (which("sing-box").is_some() && (self.marked(COMPRESSED) || self.marked("extended")))
            || self.version().contains("extended")
    }
    fn tailscale(&self, version: &str, output: &str) -> bool {
        if (which("sing-box").is_some() && self.marked(COMPRESSED)) || self.extended(version) {
            return true;
        }
        let owned;
        let tags = if output.is_empty() {
            owned = self.output();
            &owned
        } else {
            output
        };
        tags.split(|c: char| c.is_ascii_whitespace() || c == ',' || c == ':')
            .any(|v| v == "with_tailscale")
    }
    fn tiny(&self, version: &str, tags: &str) -> bool {
        if which("sing-box").is_some() && self.marked(COMPRESSED) {
            return false;
        }
        let current;
        let effective = if version.is_empty() {
            current = self.version();
            current.as_str()
        } else {
            version
        };
        !self.extended(effective)
            && (self.package("sing-box-tiny")
                || (self.marked("tiny") && !self.tailscale(version, tags)))
    }
    pub fn variant(&self) -> &'static str {
        if which("sing-box").is_none() {
            return "not-installed";
        }
        if self.marked(COMPRESSED) {
            return COMPRESSED;
        }
        let version = self.version();
        if self.extended(&version) {
            "extended"
        } else if self.tiny(&version, "") {
            "tiny"
        } else {
            "stable"
        }
    }

    fn configure(&self) -> Result<()> {
        let mut db = self.router.cursor()?;
        let settings = db.section(&uci::package(), "settings");
        if read(variant_path()).trim() == COMPRESSED && install(self.router).is_err() {
            return Err(fatal(
                "Failed to install managed sing-box service for compressed binary. Aborted.",
            ));
        }
        ensure_main(&mut db)?;
        let source = settings.s("config_path");
        let provider = runtime_config();
        let config = if hot_update(&settings) {
            &provider
        } else {
            &source
        };
        let mut changed = false;
        let mut configure = |key: &str, value: &str, info: &str| -> Result<bool> {
            let path = format!("sing-box.main.{key}");
            if db.get(&path)?.trim() == value {
                return Ok(false);
            }
            require(db.exists("sing-box.main")? && db.set(&path, value)?)?;
            log("info", info);
            changed = true;
            Ok(true)
        };
        configure("enabled", "1", "sing-box service has been enabled")?;
        configure(
            "user",
            "root",
            "sing-box service user has been changed to root",
        )?;
        let path_changed = configure(
            "conffile",
            config,
            &format!("sing-box service config path set to {config}"),
        )?;
        if changed {
            require(db.commit("sing-box"))?;
        }
        if path_changed
            && config == &provider
            && self.router.invoke(
                "singbox/providers",
                &["prepare-runtime", &source, &self.version()],
            ) != 0
        {
            log(
                "warn",
                "The sing-box runtime configuration is derived at the next start of sing-box",
            );
        }
        if exists("/etc/rc.d/S99sing-box") {
            log("info", "Disabling standalone sing-box autostart");
            quiet(INIT, &["disable"]);
        }
        Ok(())
    }
}

pub(in crate::router) fn parse_version(s: &str) -> &str {
    s.lines()
        .next()
        .and_then(|v| v.split_ascii_whitespace().last())
        .unwrap_or_default()
}
fn ensure_main(db: &mut uci::Cursor) -> Result<()> {
    require(db.exists("sing-box.main")? || db.set("sing-box.main", "sing-box")?)
}
// Transfer only an explicitly managed unit. The previous package's removal
// hook uses this exact marker to decide whether it should delete the unit.
pub(in crate::router) fn transfer_unit() -> io::Result<()> {
    if Path::new(INIT).try_exists()? {
        let data = fs::read(INIT)?;
        if let Ok(text) = std::str::from_utf8(&data) {
            if text.contains(OLD) {
                durable(
                    INIT,
                    text.replace(OLD, "Prokop managed sing-box service for binary variants"),
                    0o755,
                )?;
            }
        }
    }
    Ok(())
}
pub(in crate::router) fn installed() -> bool {
    let data = read(INIT);
    data.contains(&env_or(
        "SB_MANAGED_SERVICE_MARKER",
        "Prokop managed sing-box service for binary variants",
    )) || (data.contains(OLD) && !compat::installed())
}
pub(in crate::router) fn install(router: &Router) -> Result<()> {
    let data = router.data("service-template", json!({}))?;
    let script = data
        .as_str()
        .filter(|v| v.starts_with("#!/bin/sh /etc/rc.common\n"))
        .ok_or_else(failed)?;
    reap_files(Path::new(INIT), ".prokop.", false);
    if fs::metadata(INIT).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 == 0o111)
        && read(INIT) == script
    {
        return Ok(());
    }
    named_replace(
        INIT,
        &format!(".prokop.{}", std::process::id()),
        script.as_bytes(),
        0o755,
        true,
    )?;
    Ok(())
}
pub(in crate::router) fn disable(router: &Router, remove: bool) -> Result<()> {
    if remove {
        if !installed() {
            return Ok(());
        }
    } else {
        let mut db = router.cursor()?;
        if ensure_main(&mut db).is_ok() {
            db.set("sing-box.main.enabled", "0")?;
            db.commit("sing-box");
        }
    }
    if exists(INIT) {
        quiet(INIT, &["stop"]);
        quiet(INIT, &["disable"]);
    }
    if remove {
        remove_file(INIT);
    }
    Ok(())
}

fn inet4(out: &str) -> String {
    for line in out.lines() {
        let mut words = line.split_ascii_whitespace();
        while let Some(word) = words.next() {
            if word == "inet" {
                if let Some((addr, _)) = words.next().and_then(|v| v.split_once('/')) {
                    if addr.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                        return addr.to_owned();
                    }
                }
            }
        }
    }
    String::new()
}
pub(in crate::router) fn device(name: &str) -> String {
    inet4(&output(
        ip_command::read_only(),
        &["-4", "addr", "show", "dev", name],
    ))
}
fn network(name: &str) -> String {
    let s = output(
        "ubus",
        &["call", &format!("network.interface.{name}"), "status"],
    );
    serde_json::from_str::<Value>(&s)
        .map(|v| v["ipv4-address"][0].s("address"))
        .unwrap_or_default()
}
pub(in crate::router) fn listen(settings: &Value, quiet: bool) -> String {
    let manual = settings.s("service_listen_address");
    if !manual.is_empty() {
        if !quiet {
            log("warn","service_listen_address is set manually; automatic listen-address detection is skipped");
        }
        return manual;
    }
    let lan = network("lan");
    if !lan.is_empty() {
        return lan;
    }
    for iface in settings
        .opt("source_network_interfaces", "br-lan")
        .split_ascii_whitespace()
    {
        let ip = network(iface);
        if !ip.is_empty() {
            return ip;
        }
        let ip = device(iface);
        if !ip.is_empty() {
            return ip;
        }
    }
    if !quiet {
        log("error","Failed to determine the listening IP address. Please open an issue to report this problem: https://github.com/Asofwar/prokop/issues");
    }
    String::new()
}

fn service_plan(router: &Router) -> Result<()> {
    let main = router.cursor()?.section("sing-box", "main");
    if !main.on("enabled") {
        return Ok(());
    }
    let config = main.opt("conffile", "/etc/sing-box/config.json");
    let work = main.opt("workdir", "/usr/share/sing-box");
    require(!config.contains(['\n', '\r']) && !work.contains(['\n', '\r']))?;
    let stderr = bit(yes(&main.opt("log_stderr", "1")));
    let user = user::service_user().unwrap_or_else(|| "root".into());
    println!("{config}\n{work}\n{stderr}\n{user}");
    Ok(())
}

pub(in crate::router) fn proxy_address(router: &Router, purpose: &str) -> Result<String> {
    Ok(
        if matches!(purpose, "lists" | "components")
            && !generator::download(&router.settings()?, purpose).is_empty()
        {
            let port = env_or("SB_SERVICE_MIXED_INBOUND_PORT", "4534")
                .parse::<u32>()
                .unwrap_or(4534)
                + u32::from(purpose == "components");
            format!(
                "{}:{port}",
                env_or("SB_SERVICE_MIXED_INBOUND_ADDRESS", "127.0.0.1")
            )
        } else {
            String::new()
        },
    )
}
pub(super) fn action(router: &Router, mode: &str, args: &[&str]) -> Result<u8> {
    let (value, tags) = (arg(args, 0), arg(args, 1));
    let binary = Binary::new(router);
    let result = match mode {
        "service-plan" => {
            service_plan(router)?;
            return Ok(0);
        }
        "version" => binary.version(),
        "version-output" => {
            print!("{}", binary.output());
            return Ok(0);
        }
        "version-from-output" => parse_version(&io::read_to_string(io::stdin())?).to_owned(),
        "variant" => binary.variant().to_owned(),
        "marker-is" => return Ok(u8::from(!binary.marked(value))),
        "is-extended" => return Ok(u8::from(!binary.extended(value))),
        "is-tiny" => return Ok(u8::from(!binary.tiny(value, tags))),
        "supports-tailscale" => return Ok(u8::from(!binary.tailscale(value, tags))),
        "read-version-state"
        | "restore-version-state"
        | "clear-version-state"
        | "write-version-state"
        | "read-variant-marker"
        | "restore-variant-marker"
        | "clear-variant-marker"
        | "write-variant-marker" => return Ok(u8::from(!marker(mode, value)?)),
        "managed-service-installed" => return Ok(u8::from(!installed())),
        "configure-service" => {
            binary.configure()?;
            return Ok(0);
        }
        "prepare-service-disabled" | "remove-managed-service-script" => {
            disable(router, mode.starts_with("remove"))?;
            return Ok(0);
        }
        "sing-box-user-status" => json_text(&user::status(router)?),
        "sing-box-prepare-user" => return Ok(u8::from(!user::prepare(router, value, true)?)),
        "ip-addr-first-inet4" => inet4(&io::read_to_string(io::stdin())?),
        "service-proxy-address" => {
            let purpose = field_or(args, 0, "lists");
            proxy_address(router, purpose)?
        }
        "service-listen-address" | "device-ipv4-address" => {
            let ip = if mode == "device-ipv4-address" {
                device(value)
            } else {
                listen(&router.settings()?, true)
            };
            require(!ip.is_empty())?;
            ip
        }
        _ => return Err(Failure(1, "Usage: singbox/runtime <operation> ...".into())),
    };
    println!("{result}");
    Ok(0)
}
