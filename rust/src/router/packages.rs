//! apk and opkg answer in several formats across OpenWrt releases.
//! Resolve the exact package, never the first virtual provider in a query.
use super::*;
fn apk_installed(name: &str) -> bool {
    quiet("apk", &["info", "-e", name])
}
pub(super) fn opkg(name: &str) -> Option<String> {
    let prefix = format!("{name} - ");
    output("opkg", &["list-installed"])
        .lines()
        .find_map(|s| s.trim().strip_prefix(&prefix).map(str::to_owned))
}
pub(super) fn installed(name: &str) -> bool {
    apk_installed(name) || opkg(name).is_some()
}
fn manifest(name: &str, text: &str) -> Option<String> {
    let mut found = false;
    for line in text.lines().map(str::trim) {
        if let Some(package) = line.strip_prefix("P:") {
            found = package == name;
        }
        if found {
            if let Some(v) = line.strip_prefix("V:").filter(|v| !v.is_empty()) {
                return Some(v.to_owned());
            }
        }
    }
    None
}
pub(super) fn apk(name: &str) -> Option<String> {
    if !apk_installed(name) {
        return None;
    }
    let prefix = format!("{name}-");
    let listed = output("apk", &["list", "--installed", name]);
    let version = listed
        .split_ascii_whitespace()
        .find_map(|s| s.strip_prefix(&prefix).filter(|v| !v.is_empty()));
    version
        .map(str::to_owned)
        .or_else(|| {
            manifest(
                name,
                &output("apk", &["list", "--installed", "--manifest", name]),
            )
        })
        .or_else(|| manifest(name, &output("apk", &["list", "--installed", "--manifest"])))
        .or_else(|| {
            output("apk", &["info", "-v", name])
                .lines()
                .find_map(|s| s.trim().strip_prefix(&prefix).map(str::to_owned))
        })
}
pub(super) fn version(name: &str) -> Option<String> {
    apk(name).or_else(|| opkg(name))
}
pub(super) fn available(name: &str) -> Option<String> {
    let raw = output(
        "apk",
        &[
            "query",
            "--from",
            "repositories",
            "--available",
            "--format",
            "json",
            "--fields",
            "name,version",
            name,
        ],
    );
    let result: Value = serde_json::from_str(&raw).ok()?;
    values(&result)
        .iter()
        .find(|p| p["name"] == name && !p.s("version").is_empty())
        .map(|p| p.s("version"))
}
pub(super) fn action(_router: &Router, args: &[&str]) -> Result<u8> {
    let name = arg(args, 1);
    if name.is_empty() || name.starts_with('-') || name.contains(char::is_whitespace) {
        return Err(failed());
    }
    let v = match arg(args, 0) {
        "installed" => return Ok(u8::from(!installed(name))),
        "apk-installed" => return Ok(u8::from(!apk_installed(name))),
        "opkg-installed" => return Ok(u8::from(opkg(name).is_none())),
        "version" => version(name),
        "apk-version" => apk(name),
        "opkg-version" => opkg(name),
        "apk-available-version" => available(name),
        _ => return Err(failed()),
    };
    println!("{}", v.unwrap_or_default());
    Ok(0)
}
