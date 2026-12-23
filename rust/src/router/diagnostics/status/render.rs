use super::*;
fn flag(v: &Value, k: &str) -> bool {
    v.s(k) == "1"
}
fn icon(ok: bool) -> &'static str {
    if ok {
        "✅"
    } else {
        "❌"
    }
}
fn version(v: &Value, key: &str) -> String {
    let raw = v.s(key);
    if raw.is_empty() {
        "unknown".into()
    } else {
        raw
    }
}
fn system(v: &Value) {
    let extended = flag(v, "sing_box_extended");
    let compressed = extended && flag(v, "sing_box_compressed");
    let tiny = flag(v, "sing_box_tiny");
    let core = if compressed {
        "extended compressed"
    } else if extended {
        "extended"
    } else if tiny {
        "tiny"
    } else {
        "regular"
    };
    let mut sb = version(v, "sing_box_version");
    if !matches!(
        sb.trim().to_lowercase().as_str(),
        "" | "loading" | "unknown" | "not installed"
    ) {
        if compressed {
            sb.push_str(" (compressed)")
        } else if tiny {
            sb.push_str(" (tiny)")
        }
    }
    println!("Sing-box core: {core}");
    println!("🕳️ Prokop:   {}", version(v, "prokop_version"));
    println!("🕳️ LuCI App:      {}", version(v, "luci_app_version"));
    println!("📦 Sing-box:      {sb}");
    for (provider, label) in [
        ("zapret", "Zapret:        "),
        ("zapret2", "Zapret2:       "),
        ("byedpi", "ByeDPI:        "),
    ] {
        if flag(v, &format!("{provider}_installed")) {
            println!("🧵 {label}{}", version(v, &format!("{provider}_version")))
        }
    }
    println!("🛜 OpenWrt:       {}", version(v, "openwrt_version"));
    println!("🛜 Device:        {}", version(v, "device_model"))
}
fn singbox(v: &Value) {
    println!("{} Sing-box installed", icon(flag(v, "sing_box_installed")));
    println!(
        "{}",
        if flag(v, "sing_box_version_ok") {
            "✅ Sing-box version is compatible (newer than 1.12.4)"
        } else {
            "❌ Sing-box version is not compatible (older than 1.12.4)"
        }
    );
    println!(
        "{}",
        if flag(v, "sing_box_extended") {
            "Sing-box extended detected"
        } else {
            "Sing-box regular build detected"
        }
    );
    for (key, label) in [
        ("service_exist", "service exist"),
        ("autostart_disabled", "autostart disabled"),
        ("process_running", "process running"),
        ("ports_listening", "listening ports"),
    ] {
        println!(
            "{} Sing-box {label}",
            icon(flag(v, &format!("sing_box_{key}")))
        )
    }
}
fn dns(v: &Value, ignore: &str) -> u8 {
    let position = |prefix: &str| {
        let count = v.number(&format!("{prefix}_count"), 0);
        if count > 1 {
            format!(
                " (priority {}/{count})",
                v.number(&format!("{prefix}_index"), 0).saturating_add(1)
            )
        } else {
            String::new()
        }
    };
    let bootstrap = v.s("bootstrap_dns_server");
    if !bootstrap.is_empty() {
        if v["bootstrap_dns_required"] == 0 {
            println!(
                "➖ Bootstrap DNS: {bootstrap} (not used: the main DNS server is an IP address)"
            )
        } else {
            println!(
                "{} Bootstrap DNS: {bootstrap}{}",
                icon(flag(v, "bootstrap_dns_status")),
                position("bootstrap_dns_server")
            )
        }
    }
    println!(
        "{} Main DNS: {} [{}]{}",
        icon(flag(v, "dns_status")),
        version(v, "dns_server"),
        version(v, "dns_type"),
        position("dns_server")
    );
    for (key, label) in [("main", "Main"), ("bootstrap", "Bootstrap")] {
        let pending = &v["dns_recovery"][key];
        if pending["reason"] == "awaiting_recovery" {
            println!(
                "⏳ {label} DNS priority {}: waiting for recovery ({}/{} checks passed)",
                pending.number("candidate", 0).saturating_add(1),
                pending.s("successes"),
                pending.s("threshold")
            );
        }
    }
    println!("{} DNS on router", icon(flag(v, "dns_on_router")));
    if v["dns_interception"] == 1 {
        println!("⚠️ Plain DNS (port 53) is intercepted on the way: an address without a DNS server answered")
    }
    if ignore == "1" {
        println!("⚠️ dont_touch_dhcp is enabled. 📄 DHCP config:");
        10
    } else if !flag(v, "dhcp_config_status") {
        println!("❌ DHCP configuration differs from template. 📄 DHCP config:");
        10
    } else {
        println!("✅ /etc/config/dhcp");
        0
    }
}
fn firewall(v: &Value) {
    println!("{} Table exist", icon(flag(v, "table_exist")));
    for (key, label) in [
        ("mangle", "mangle"),
        ("mangle_output", "mangle output"),
        ("proxy", "proxy"),
    ] {
        println!(
            "{} Rules {label} exist",
            icon(flag(v, &format!("rules_{key}_exist")))
        );
        let prefix = if flag(v, &format!("rules_{key}_counters")) {
            "✅"
        } else {
            "⚠️ "
        };
        println!("{prefix} Rules {label} counters")
    }
    println!(
        "{}",
        if flag(v, "rules_other_mark_exist") {
            "⚠️  Additional marking rules found:"
        } else {
            "✅ No other marking rules found"
        }
    )
}
pub(in crate::router) fn global(mode: &str, v: &Value, arg: &str) -> u8 {
    match mode {
        "global-system-info" => system(v),
        "global-sing-box-check" => singbox(v),
        "global-fakeip-check" if v.on("fakeip") => {
            println!("✅ Sing-box FakeIP DNS works: {}", v.s("IP"))
        }
        "global-fakeip-check" => println!("❌ Sing-box FakeIP DNS does NOT work"),
        "global-dns-check" => return dns(v, arg),
        "global-nft-check" if v.is_object() => firewall(v),
        "global-nft-other-mark-exists" => return u8::from(!flag(v, "rules_other_mark_exist")),
        _ => return 1,
    }
    0
}
pub(in crate::router) fn logs(data: &str, needle: Option<&str>, count: usize) -> u8 {
    let mut lines = std::collections::VecDeque::new();
    let mut seen = false;
    let mut started = false;
    let mut truncated = false;
    for line in data.lines().filter(|s| !s.is_empty()) {
        let core = line.contains("sing-box");
        let service = line.contains("prokop");
        if !needle.map_or(core || service, |value| line.contains(value)) {
            continue;
        }
        let selected = if core
            && needle.is_none_or(|v| v == "sing-box")
            && line.contains("UDP is not supported by outbound:")
        {
            if seen {
                continue;
            }
            seen = true;
            "UDP traffic through HTTP outbounds is not supported by sing-box; repeated UDP warnings for HTTP outbounds are hidden by Prokop."
        } else {
            if needle.is_none() && service && line.contains("Starting Prokop") {
                lines.clear();
                started = true;
                truncated = false
            }
            line
        };
        let limit = if needle.is_some() {
            count.max(1)
        } else if started {
            500
        } else {
            100
        };
        if lines.len() == limit {
            lines.pop_front();
            truncated = true
        }
        lines.push_back(selected)
    }
    if lines.is_empty() {
        return 1;
    }
    if needle.is_none() {
        if !started {
            println!("No 'Starting Prokop' message found, showing last 100 lines")
        } else if truncated {
            println!("Showing the last 500 lines since Prokop started")
        }
    }
    for line in lines {
        println!("{line}")
    }
    0
}
