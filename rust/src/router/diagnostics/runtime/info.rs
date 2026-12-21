//! Build the cache key and response from the same component inventory.
//! A stale variant marker cannot override an installed package.
use super::*;
use std::os::unix::fs::MetadataExt;
const PROVIDERS: [&str; 3] = ["zapret", "zapret2", "byedpi"];

fn luci_version(c: &Value) -> String {
    let path = Path::new(&c.s("PROKOP_LUCI_VIEW_DIR")).join("main.js");
    let Ok(data) = fs::read_to_string(path) else {
        return "not installed".into();
    };
    data.lines()
        .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            if !key
                .split_whitespace()
                .eq(["var", "PROKOP_LUCI_APP_VERSION"])
            {
                return None;
            }
            value
                .trim_start()
                .strip_prefix('"')?
                .split_once('"')
                .map(|p| p.0.to_string())
        })
        .unwrap_or_default()
}
fn binary_signature() -> String {
    let file = env_or("PROKOP_DIAGNOSTICS_SING_BOX_BIN_PATH", "/usr/bin/sing-box");
    fs::metadata(file)
        .map(|s| format!("{}:{}:{}:{}", s.ino(), s.len(), s.mtime(), s.ctime()))
        .unwrap_or_default()
}
fn manifest(s: &str) -> Option<&'static str> {
    ["sing-box-extended", "sing-box-tiny", "sing-box"]
        .into_iter()
        .find(|name| {
            s.lines()
                .any(|l| l.split_whitespace().next() == Some(*name))
        })
}
fn package() -> &'static str {
    manifest(&output("apk", &["list", "--installed", "--manifest"]))
        .or_else(|| manifest(&output("opkg", &["list-installed"])))
        .unwrap_or_default()
}
fn inventory(router: &Router) -> Result<Value> {
    let c = constants(router)?;
    let mut key = json!({
        "prokop_version":c.s("PROKOP_VERSION"),"luci_app_version":luci_version(&c),
        "sing_box_binary_signature":binary_signature(),"sing_box_package":package(),
        "zapret_manager_installed":u8::from(components::action::manager_installed())
    });
    for name in PROVIDERS {
        let installed = router.check(&format!("providers/{name}/runtime"), &["installed"]);
        key[format!("{name}_installed")] = u8::from(installed).into()
    }
    Ok(key)
}
fn capabilities(router: &Router, data: &mut Value) {
    let package = data.s("sing_box_package");
    let active = router.check("service/ui", &["component-action-running-for", "sing_box"]);
    let marker = |variant: &str| router.check(SB, &["marker-is", variant]);
    let compressed = package.is_empty() && marker("extended-compressed");
    let packaged =
        package == "sing-box-extended" || compressed || package.is_empty() && marker("extended");
    let mut raw = String::new();
    let mut version = if which("sing-box").is_none() {
        "not installed".into()
    } else if active || packaged {
        router.text(SB, &["read-version-state"], || {
            head(singbox::service::version_path())
        })
    } else {
        raw = router.text(SB, &["version-output"], || {
            singbox::service::Binary::new(router).output()
        });
        singbox::service::parse_version(&raw).to_string()
    };
    if version.is_empty() {
        version = "unknown".into()
    }
    let extended = packaged || package.is_empty() && router.check(SB, &["is-extended", &version]);
    let tiny = package == "sing-box-tiny" || package.is_empty() && !extended && marker("tiny");
    let tags = raw
        .lines()
        .filter_map(|s| s.strip_prefix("Tags:"))
        .any(|s| {
            s.split([',', ':', ' ', '\t'])
                .any(|tag| tag == "with_tailscale")
        });
    let tailscale = extended || !tiny && (tags || raw.is_empty() && active && package.is_empty());
    data["sing_box_version"] = version.into();
    for (key, value) in [
        ("extended", extended),
        ("tiny", tiny),
        ("compressed", compressed),
        ("tailscale", tailscale),
    ] {
        data[format!("sing_box_{key}")] = u8::from(value).into()
    }
}

fn card(router: &Router, data: &mut Value) {
    let card = router.query("torrserver/manager", &["card-status"], || {
        torrserver::Server::new().status(router, true)
    });
    for (key, value) in [
        ("running", card["direct"].number("running", 0)),
        ("installed", card.number("installed", 0)),
        ("service_running", card.number("running", 0)),
        ("foreign", card.number("foreign", 0)),
        (
            "recommended_cache_mib",
            card.number("recommended_cache_mib", 0),
        ),
        ("direct_available", card["direct"].number("available", 0)),
        ("direct_enabled", card["direct"].number("enabled", 0)),
        ("direct_active", card["direct"].number("active", 0)),
    ] {
        data[format!("torrserver_{key}")] = value.into()
    }
    data["torrserver_version"] = card.s("version").into();
    data["torrserver_port"] = card.s("port").into();
}
fn known(value: String) -> String {
    if value.is_empty() {
        "unknown".into()
    } else {
        value
    }
}
fn build(router: &Router, mut data: Value) -> Result<Value> {
    data["prokop_latest_version"] = known(head(latest_cache())).into();
    capabilities(router, &mut data);
    for name in PROVIDERS {
        let version = if data.on(&format!("{name}_installed")) {
            known(router.text(
                &format!("providers/{name}/runtime"),
                &["package-version"],
                || providers::package_version(router, name),
            ))
        } else {
            "not installed".into()
        };
        data[format!("{name}_version")] = version.into()
    }
    data["packet_steering_mode"] = router
        .cursor()?
        .get("network.@globals[0].packet_steering")?
        .trim()
        .into();
    let settings = router.settings()?;
    let direct = settings.on("direct_proxy_enabled");
    data["direct_proxy_enabled"] = u8::from(direct).into();
    data["direct_proxy_address"] = if direct {
        router
            .text(SB, &["service-listen-address"], || {
                singbox::service::listen(&settings, true)
            })
            .trim()
            .into()
    } else {
        json!("")
    };
    data["direct_proxy_port"] = settings.opt("direct_proxy_port", "2080").into();
    card(router, &mut data);
    let release = read("/etc/os-release")
        .lines()
        .find_map(|line| line.strip_prefix("OPENWRT_RELEASE="))
        .unwrap_or_default()
        .trim_matches(['"', '\''])
        .to_string();
    data["openwrt_version"] = known(release).into();
    data["device_model"] = known(head("/tmp/sysinfo/model")).into();
    data["generated_at"] = now().as_secs().into();
    Ok(data)
}
pub(super) fn fresh(router: &Router) -> Result<Value> {
    build(router, inventory(router)?)
}
pub(super) fn get(router: &Router) -> Result<Value> {
    let file = runtime_file("PROKOP_SYSTEM_INFO_CACHE_FILE", "system-info.json");
    let ttl = number_env("PROKOP_SYSTEM_INFO_CACHE_TTL", 3600);
    let mut cached = bounded_json(&file, 256 * 1024);
    let generated = cached.number("generated_at", 0).max(0) as u64;
    let key = inventory(router)?;
    if cached.is_object()
        && generated > 0
        && now()
            .as_secs()
            .checked_sub(generated)
            .is_some_and(|age| ttl == 0 || age < ttl)
        && key
            .as_object()
            .into_iter()
            .flatten()
            .all(|(k, v)| &cached[k] == v)
    {
        card(router, &mut cached);
        return Ok(cached);
    }
    let data = build(router, key)?;
    router.check("subscription/cache", &["ensure-runtime-dirs"]);
    let _ = private_json(&file, &data);
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn package_tokens_are_exact_and_order_independent() {
        assert_eq!(manifest("sing-box-tools 1\nsing-box-tiny-test 2\n"), None);
        assert_eq!(
            manifest("sing-box 1\nsing-box-tiny 2\nsing-box-extended 3"),
            Some("sing-box-extended")
        );
    }
}
