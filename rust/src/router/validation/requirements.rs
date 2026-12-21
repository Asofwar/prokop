use super::*;
use singbox::service;
use std::time::{Duration, Instant};

const BINARIES: [(&str, &str, &str); 3] = [
    ("zapret", "Zapret", "ZAPRET_PROVIDER_NFQWS_BIN"),
    ("zapret2", "Zapret2", "ZAPRET2_PROVIDER_NFQWS2_BIN"),
    ("byedpi", "ByeDPI", "BYEDPI_BIN"),
];

pub(super) fn providers(c: &Value, overrides: &Value) -> Value {
    let mut result = json!({});
    for (action, _, key) in BINARIES {
        let field = format!("{action}_installed");
        let installed = if overrides[&field].is_null() {
            executable(c.s(key))
        } else {
            references::flag(&overrides.s(&field))
        };
        set(&mut result, action, installed);
    }
    result
}
fn probe() -> Option<String> {
    use std::io::Read;
    let tmp = Temp::new().ok()?;
    let file = OpenOptions::new().write(true).open(&tmp.0).ok()?;
    let mut child = command("sing-box", &["version"])
        .stdin(Stdio::null())
        .stdout(file)
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if start.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    fs::File::open(&tmp.0)
        .ok()?
        .take(65536)
        .read_to_string(&mut out)
        .ok()?;
    Some(out)
}
// Older indexes use "version:arch". apk-tools v3 separates the fields
// with spaces. Match the package and the numeric release suffix exactly.
fn apk_version(line: &str) -> Option<String> {
    let package = line.split_ascii_whitespace().next()?.split(':').next()?;
    let body = package.strip_prefix("sing-box-")?;
    let body = body
        .strip_prefix("tiny-")
        .or_else(|| body.strip_prefix("extended-"))
        .unwrap_or(body);
    let (version, release) = body.rsplit_once("-r")?;
    (digits(release) && version.as_bytes().first().is_some_and(u8::is_ascii_digit))
        .then(|| version.replace('_', "-"))
}

#[test]
fn apk_sing_box_formats() {
    let line="sing-box-1.13.21-r2 aarch64_cortex-a53 {feeds/packages/net/sing-box} (GPL-3.0-or-later) [installed]";
    assert_eq!(apk_version(line).as_deref(), Some("1.13.21"));
    assert_eq!(
        apk_version("sing-box-tiny-1.12.0_beta2-r3:x86_64").as_deref(),
        Some("1.12.0-beta2")
    );
    for bad in [
        "sing-box-docs-1.13.21-r2",
        "sing-box-1.12-r",
        "sing-box-1.12-r1x",
        "other-1.13.21-r1",
    ] {
        assert_eq!(apk_version(bad), None);
    }
}
fn installed() -> String {
    if which("apk").is_some() {
        if let Some(version) = output("apk", &["list", "--installed"])
            .lines()
            .find_map(apk_version)
        {
            return version;
        }
    }
    let out = output("opkg", &["list-installed", "sing-box"]);
    let mut fields = out.split_ascii_whitespace();
    if fields.next() == Some("sing-box") && fields.next() == Some("-") {
        fields.next().unwrap_or_default().into()
    } else {
        String::new()
    }
}
#[derive(Default)]
pub(super) struct Version {
    pub name: String,
    output: String,
    compressed: bool,
}
impl Version {
    pub fn detect(c: &Value) -> Self {
        let compressed = read(c.opt("SB_VARIANT_STATE_FILE", "/etc/prokop/sing-box-variant"))
            .trim()
            == "extended-compressed";
        let output = if !compressed && which("sing-box").is_some() {
            probe().unwrap_or_default()
        } else {
            String::new()
        };
        let mut name = if compressed {
            head(c.opt("SB_VERSION_STATE_FILE", "/etc/prokop/sing-box-version"))
        } else {
            service::parse_version(&output).to_string()
        };
        if name.is_empty() {
            name = installed();
        }
        Self {
            name,
            output,
            compressed,
        }
    }
    fn older(&self, min: &str) -> bool {
        !self.name.is_empty() && core::version_compare(&self.name, min).is_lt()
    }
    fn features(&self, data: &Value) -> Check {
        let s = &data["settings"];
        let version = &self.name;
        let sections = data.items("sections");
        let enabled = sections.iter().filter(|s| s.flag("enabled", true));
        if let Some(rule) = enabled
            .clone()
            .find(|s| {
                DEVICES
                    .iter()
                    .any(|k| !s["__inputs"]["devices"][*k].items("macs").is_empty())
            })
            .filter(|_| self.older("1.14.0"))
        {
            let name = rule.s(".name");
            return Err(format!("Rule '{name}' selects devices by MAC address, which needs sing-box 1.14 or later (installed: {version}). Update sing-box or choose the devices by IP address. Aborted."));
        }
        let doq = s["dns_type"] == "doq"
            || enabled
                .clone()
                .any(|r| r["action"] == "dns" && r["dns_type"] == "doq");
        if doq
            && !self.compressed
            && !version.contains("-extended-")
            && !self.output.is_empty()
            && !self
                .output
                .split(|c: char| c.is_ascii_whitespace() || c == ',' || c == ':')
                .any(|v| v == "with_quic")
        {
            return Err("DNS over QUIC (DoQ) needs a sing-box build with QUIC support (with_quic). Choose DoH or DoT, or install sing-box-extended. Aborted.".into());
        }
        if !s.on("dns_mtls_enabled") {
            return Ok(());
        }
        if self.older("1.13.0") {
            return Err(format!("DoH client certificate needs sing-box 1.13.0 or newer (installed: {version}). Update sing-box or turn the client certificate off. Aborted."));
        }
        for (key, label) in [
            ("dns_mtls_client_certificate", "certificate"),
            ("dns_mtls_client_key", "private key"),
        ] {
            let path = s.s(key);
            let Some(info) = fs::metadata(&path).ok().filter(|m| m.is_file()) else {
                return Err(format!("DoH client {label} file {path} was not found. Copy it to the router or turn the client certificate off. Aborted."));
            };
            if label == "private key" && info.permissions().mode() & 4 != 0 {
                log("warn",&format!("DoH client private key file {path} is readable by every user of the router; restrict it with chmod 600"));
            }
        }
        Ok(())
    }
}
pub(super) fn dhcp(path: &str) -> u8 {
    let Ok(raw) = fs::read_to_string(path) else {
        return 2;
    };
    u8::from(
        !["doh_backup_noresolv", "doh_backup_server", "doh_server"]
            .iter()
            .any(|s| raw.contains(s)),
    )
}
pub(super) fn active(interfaces: &[Value]) -> bool {
    executable("/etc/init.d/mwan3")
        && fs::metadata("/etc/config/mwan3").is_ok_and(|m| m.len() > 0)
        && interfaces.iter().any(|s| s.s("enabled") == "1")
        && (quiet("/etc/init.d/mwan3", &["status"]) || quiet("/etc/init.d/mwan3", &["enabled"]))
}
pub(super) fn mwan(text: &str) -> bool {
    let mut sections = std::collections::HashSet::new();
    let mut enabled = std::collections::HashSet::new();
    for line in text.lines() {
        let Some((key, value)) = line.strip_prefix("mwan3.").and_then(|l| l.split_once('=')) else {
            continue;
        };
        let value = value.replace(['\'', '"'], "");
        if !key.contains('.') && value.trim() == "interface" {
            sections.insert(key);
        } else if let Some(name) = key.strip_suffix(".enabled") {
            if value.trim() == "1" {
                enabled.insert(name);
            } else {
                enabled.remove(name);
            }
        }
    }
    !sections.is_disjoint(&enabled)
}
fn runtime(router: &Router, data: &Value, providers: &Value) -> Check {
    let c = &data["constants"];
    let sections = data.items("sections");
    let enabled = sections.iter().filter(|s| s.flag("enabled", true));
    let has = |wanted: &str| {
        enabled.clone().any(|s| {
            s["__inputs"]
                .list("community")
                .iter()
                .any(|s| s.eq_ignore_ascii_case(wanted))
        })
    };
    if has("discord") && has("cloudflare") {
        log("warn","Discord and Cloudflare built-in lists are enabled together; broad Cloudflare ranges can route unrelated traffic, torrents included, through a proxy depending on section order");
    }
    if which("nft").is_none() {
        return Err("Required nftables executable 'nft' is missing. Install package 'nftables-json' and start Prokop again. Aborted.".into());
    }
    ip_command::resolve().check()?;
    let detected = Version::detect(c);
    let version = &detected.name;
    if version.is_empty() && (!detected.compressed || which("sing-box").is_none()) {
        return Err("Package 'sing-box' is not installed. Aborted.".into());
    }
    let min = c.s("SB_REQUIRED_VERSION");
    if detected.older(&min) {
        return Err(format!("Package 'sing-box' version ({version}) is lower than the required minimum ({min}). Update sing-box: opkg update && opkg remove sing-box && opkg install sing-box. Aborted."));
    }
    detected.features(data)?;
    if !executable("/etc/init.d/sing-box") && detected.compressed {
        let _ = service::install(router);
    }
    if !executable("/etc/init.d/sing-box") {
        return Err("Service 'sing-box' is missing. Install a sing-box package or reinstall the compressed sing-box-extended binary variant. Aborted.".into());
    }
    if dhcp("/etc/config/dhcp") == 0 {
        log("error","https-dns-proxy is enabled in DHCP config. Disable it or edit /etc/config/dhcp before starting Prokop.");
    }
    if enabled
        .clone()
        .any(|s| references::has_sources(s) || providers.on(&s.s("action")))
    {
        log("debug", "Proxy outbound configuration found");
    } else {
        log("warn","No proxy outbound sections found. Prokop will use direct and/or provider-only routing.");
    }
    Ok(())
}
pub(super) fn check(router: &Router, data: &Value, providers: &Value) -> u8 {
    log("info", "Checking required packages and runtime settings");
    if let Err(msg) = runtime(router, data, providers) {
        log("error", &msg);
        return 1;
    }
    let c = &data["constants"];
    for (kind, display, key) in BINARIES {
        if !data
            .items("sections")
            .iter()
            .any(|s| s.flag("enabled", true) && s["action"] == kind)
        {
            continue;
        }
        if !providers.on(kind) {
            let bin = c.s(key);
            let what = if kind == "byedpi" {
                "package"
            } else {
                "provider"
            };
            log("error",&format!("{display} provider is not available at {bin}. Rules with action '{kind}' will be skipped until the {kind} {what} is installed."));
            continue;
        }
        let prefix = kind.to_ascii_uppercase();
        if ["STATE", "PID", "CHILD_PID", "LOG"]
            .iter()
            .any(|k| fs::create_dir_all(c.s(&format!("{prefix}_{k}_DIR"))).is_err())
        {
            let name = if kind == "byedpi" { display } else { kind };
            let path = c.s(&format!("{prefix}_STATE_DIR"));
            log(
                "fatal",
                &format!("Failed to prepare the Prokop {name} state directory in {path}. Aborted."),
            );
            return 1;
        }
    }
    0
}
