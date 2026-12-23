//! OpenWrt's /sbin/ip can point at the BusyBox applet after an upgrade.
//! Select the binary once per routing operation, before touching rt_tables.
use super::*;

enum Kind {
    Iproute2(String),
    Busybox,
    Unknown,
}

fn classify(path: &str) -> Kind {
    if fs::canonicalize(path).is_ok_and(|p| p.file_name().is_some_and(|n| n == "busybox")) {
        return Kind::Busybox;
    }
    let Ok(out) = command(path, &["-V"]).output() else {
        return Kind::Unknown;
    };
    let banner = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if banner.contains("BusyBox") {
        return Kind::Busybox;
    }
    if let Some((_, rest)) = banner.split_once("iproute2-") {
        let version = rest
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .next()
            .unwrap_or_default();
        if !version.is_empty() {
            return Kind::Iproute2(version.into());
        }
    }
    // Keep wrappers with an unrecognised banner usable, as in core.ip_command.
    Kind::Unknown
}

pub(super) struct IpCommand {
    path_ip: Option<String>,
    full: String,
    fallback: bool,
    kind: Option<Kind>,
}

// One CLI invocation can install, validate and roll back several policy
// tables. Keep the same program throughout that transaction.
pub(super) fn resolve() -> &'static IpCommand {
    static CHOICE: std::sync::OnceLock<IpCommand> = std::sync::OnceLock::new();
    CHOICE.get_or_init(detect)
}

pub(super) fn read_only() -> &'static str {
    resolve().path().unwrap_or("ip")
}

fn detect() -> IpCommand {
    let path_ip = which("ip")
        .filter(|path| path.is_absolute())
        .and_then(|path| path.into_os_string().into_string().ok());
    let full = env_or("PROKOP_IP_FULL_PATH", "/usr/libexec/ip-full");
    let mut kind = path_ip.as_deref().map(classify);
    let mut fallback = false;
    if matches!(kind, None | Some(Kind::Busybox)) && executable(&full) {
        let candidate = classify(&full);
        if !matches!(candidate, Kind::Busybox) {
            kind = Some(candidate);
            fallback = true;
        }
    }
    IpCommand {
        path_ip,
        full,
        fallback,
        kind,
    }
}

impl IpCommand {
    pub(super) fn path(&self) -> Option<&str> {
        if self.fallback {
            Some(&self.full)
        } else if matches!(self.kind, Some(Kind::Busybox)) {
            None
        } else {
            self.path_ip.as_deref()
        }
    }

    pub(super) fn describe(&self) -> String {
        let problem = match &self.path_ip {
            Some(ip) => format!("'ip' ({ip}) is BusyBox"),
            None => "No 'ip' command is found".into(),
        };
        let full = &self.full;
        let Some(path) = self.path() else {
            let reason = if self.path_ip.is_some() {
                ", which cannot set Prokop's routing rules,"
            } else {
                ""
            };
            return format!("{problem}{reason} and {full} is missing. Install package 'ip-full'.");
        };
        if self.fallback {
            let scope = if self.path_ip.is_some() {
                ""
            } else {
                " in PATH"
            };
            return format!("{problem}{scope}; Prokop uses {full}. Reinstall package 'ip-full' to restore the link.");
        }
        match &self.kind {
            Some(Kind::Iproute2(version)) => format!("'ip' is {path} (iproute2 {version})"),
            _ => format!("'ip' is {path}"),
        }
    }

    pub(super) fn check(&self) -> std::result::Result<(), String> {
        if self.path().is_none() {
            return Err(format!("{} Aborted.", self.describe()));
        }
        if self.fallback {
            log("warn", &self.describe());
        }
        Ok(())
    }

    pub(super) fn row(&self) -> Value {
        let (kind, version) = match &self.kind {
            Some(Kind::Iproute2(version)) => (Some("iproute2"), Some(version)),
            Some(Kind::Busybox) => (Some("busybox"), None),
            Some(Kind::Unknown) => (Some("unknown"), None),
            None => (None, None),
        };
        let source = self
            .path()
            .map(|_| if self.fallback { "ip_full" } else { "path" });
        let ok = source == Some("path") && version.is_some();
        let mut row = json!({"state":if ok {"ok"} else {"warning"}, "provenance":"observed",
            "path":self.path(),"path_ip":self.path_ip, "source":source,"kind":kind,"version":version});
        if source != Some("path") {
            row["reason"] = if self.path_ip.is_some() {
                "path_ip_busybox"
            } else {
                "path_ip_missing"
            }
            .into();
        }
        row
    }
}
