use super::*;
use status::render::global as render;
const BAR: &str = "━━━━━━━━━━━━━━━━━━━━━━━━━━━";
fn title(s: &str) {
    println!("{BAR}\n{s}")
}
fn config(file: &str, mode: &str) {
    let data = read(file);
    if mode == "raw" {
        print!("{data}")
    } else if let Ok(masked) = status::mask::config(&data, mode) {
        print!("{masked}")
    }
}
fn network(router: &Router, visibility: &str, c: &Value) -> Result<()> {
    let mut cursor = router.cursor()?;
    if cursor.exists("network.wan")? {
        config(
            "/etc/config/network",
            if visibility == "raw" {
                "raw"
            } else {
                "wan-config-masked"
            },
        )
    } else {
        println!("❌ WAN configuration not found")
    }
    let data = sections::network(router)?;
    for line in status::endpoints(&data, &c.s("CLOUDFLARE_OCTETS"), false) {
        if let Some((mode, value)) = line.split_once('\t') {
            if mode == "prefix" {
                println!("{BAR}")
            }
            println!("⚠️ WARP detected: {value}")
        }
    }
    for key in status::endpoints(&data, "", true) {
        let routes = cursor.get(&format!("{key}.allowed_ips"))?;
        let defaults = routes
            .split_whitespace()
            .filter(|&s| matches!(s, "0.0.0.0/0" | "::/0"))
            .collect::<Vec<_>>();
        if !defaults.is_empty() {
            title(&format!(
                "⚠️ WG Route allowed IP enabled with {}",
                defaults.join(", ")
            ))
        }
    }
    for name in ["zapret", "zapret2"] {
        let init = format!("/etc/init.d/{name}");
        if !executable(&init) {
            continue;
        }
        if quiet(&init, &["status"]) {
            title(&format!("⚠️ Standalone {name} service is active. Prokop uses separate queues, but packet-level policy overlap is possible."))
        } else if quiet(&init, &["enabled"]) {
            title(&format!("⚠️ Standalone {name} autostart is enabled. Prokop will not modify /etc/config/{name}."))
        }
    }
    Ok(())
}

pub(super) fn global(router: &Router, a: &str, b: &str) -> Result<u8> {
    let visibility = match a {
        "raw" | "masked" => a,
        _ if b == "raw" => "raw",
        _ => "masked",
    };
    println!("📡 Global check run!");
    title("🛠️ System info");
    match info::fresh(router) {
        Ok(v) => {
            render("global-system-info", &v, "");
        }
        Err(_) => println!("❌ Failed to parse system info"),
    }
    title("➡️ DNS status");
    match dns::check(router) {
        Ok(v) => {
            if render("global-dns-check", &v, bit(v.on("dont_touch_dhcp"))) == 10 {
                config("/etc/config/dhcp", "dhcp-dnsmasq-config")
            }
        }
        Err(_) => println!("❌ Failed to get DNS info"),
    }
    title("📦 Sing-box status");
    render("global-sing-box-check", &checks::singbox(router)?, "");
    title("🧱 NFT rules status");
    let c = constants(router)?;
    let nft = checks::nft_rules(&c);
    if render("global-nft-check", &nft, "") == 0 && nft.on("rules_other_mark_exist") {
        for line in status::marks(&output("nft", &["list", "ruleset"]), &c.s("NFT_TABLE_NAME")) {
            println!("{line}")
        }
    }
    title("📄 Prokop config");
    show(router, false, visibility, true)?;
    title("🧪 Prokop configuration validation");
    let result = router
        .module("config/validator", &["validate-runtime"])
        .output();
    if result.as_ref().is_ok_and(|v| v.status.success()) {
        println!("✅ Prokop configuration is valid")
    } else {
        let message = result
            .ok()
            .filter(|_| visibility == "raw")
            .map(|v| String::from_utf8_lossy(&v.stdout).trim().to_string())
            .unwrap_or_default();
        println!(
            "❌ {}",
            if message.is_empty() {
                "Prokop configuration validation failed"
            } else {
                &message
            }
        )
    }
    title("📄 WAN config");
    network(router, visibility, &c)?;
    title("🥸 FakeIP status");
    render("global-fakeip-check", &checks::fakeip(router)?, "");
    Ok(0)
}
fn heading(title: &str) {
    println!("\n=== {title} ===")
}
fn section(title: &str, program: &str, args: &[&str]) {
    heading(title);
    let (status, data) =
        combined(&mut command(program, args)).unwrap_or_else(|_| (1, String::new()));
    if data.is_empty() {
        println!("(no output)")
    } else {
        print!("{data}")
    }
    if status != 0 {
        println!("[exit status: {status}]")
    }
}
pub(super) fn support(router: &Router) -> Result<u8> {
    println!("⚠️ CONFIDENTIAL SUPPORT REPORT / КОНФИДЕНЦИАЛЬНЫЙ ОТЧЁТ ДЛЯ ПОДДЕРЖКИ\n");
    println!("This file contains proxy and subscription URLs, UUIDs, passwords, keys, tokens, client domains and IP addresses, process command lines, and network configuration. Share it only with a trusted support specialist.\n");
    println!("Файл содержит ссылки прокси и подписок, UUID, пароли, ключи, токены, домены и IP-адреса клиентов, параметры процессов и сетевую конфигурацию. Передавайте его только доверенному специалисту.\n");
    let c = constants(router)?;
    println!("Generated: {}", output("date", &["-Iseconds"]).trim());
    println!("Prokop version: {}", c.s("PROKOP_VERSION"));
    heading("Global check (raw)");
    global(router, "raw", "raw")?;
    heading("Generated sing-box configuration (raw)");
    show(router, true, "raw", true)?;
    section("System uptime", "uptime", &[]);
    section("Memory", "free", &[]);
    section("Filesystems", "df", &["-h"]);
    section("Processes and full arguments", "ps", &["w"]);
    section("Listening sockets", "netstat", &["-lnp"]);
    let ip = ip_command::resolve();
    heading("ip command");
    println!("{}", ip.describe());
    for (kind, tail) in [
        ("addresses", &["-details", "address", "show"][..]),
        ("rules", &["rule", "show"][..]),
        (
            "routes (all tables)",
            &["route", "show", "table", "all"][..],
        ),
    ] {
        for family in ["-4", "-6"] {
            let mut args = vec![family];
            args.extend_from_slice(tail);
            section(
                &format!("IPv{} {kind}", &family[1..]),
                ip_command::read_only(),
                &args,
            )
        }
    }
    heading("Prokop nftables summary and set sizes");
    checks::nft(router)?;
    section(
        "nftables ruleset with handles (set contents omitted)",
        "nft",
        &["-a", "-t", "list", "ruleset"],
    );
    for name in ["prokop", "dhcp", "network", "firewall"] {
        let label = format!("/etc/config/{name}");
        heading(&label);
        let file = if name == "prokop" { path() } else { label };
        if let Ok(data) = fs::read_to_string(&file) {
            print!("{data}");
            if !data.ends_with('\n') {
                println!()
            }
        } else {
            println!("(file not found: {file})")
        }
    }
    section(
        "Prokop runtime files",
        "ls",
        &["-laR", &state_dir().to_string_lossy()],
    );
    section(
        "Sing-box runtime files",
        "ls",
        &["-laR", &c.s("TMP_SING_BOX_FOLDER")],
    );
    section("Recent system log", "logread", &["-l", "500"]);
    section("Kernel log", "dmesg", &[]);
    Ok(0)
}

fn scrub(data: &str, secret: &str) -> String {
    let mut report = String::with_capacity(data.len());
    for line in data.split_inclusive('\n') {
        if let Some((prefix, tail)) = line.split_once("yacd_secret_key") {
            report.push_str(prefix);
            report.push_str("yacd_secret_key");
            let suffix = tail.strip_prefix(['\'', '"']).unwrap_or(tail);
            report.push_str(&tail[..tail.len() - suffix.len()]);
            report.extend(
                suffix
                    .chars()
                    .take_while(|c| matches!(c, ' ' | '\t' | '=' | ':')),
            );
            report.push_str("'MASKED'");
            if line.ends_with('\n') {
                report.push('\n')
            }
        } else {
            report.push_str(line)
        }
    }
    let escaped = json_text(&json!(secret));
    let escaped = &escaped[1..escaped.len() - 1];
    if !escaped.is_empty() && escaped != secret {
        report = report.replace(escaped, "MASKED")
    }
    if !secret.is_empty() {
        report = report.replace(secret, "MASKED")
    }
    report
}
pub(super) fn masked(router: &Router) -> Result<u8> {
    let cfg = router.settings()?;
    let secret = cfg.s("yacd_secret_key");
    let secret = secret.trim();
    if secret.is_empty() {
        return support(router);
    }
    let mut cmd = router.subcommand(
        "diagnostics/runtime",
        &["support-report-unredacted"],
        router.installed(),
    );
    let (code, data) = combined(&mut cmd)?;
    print!("{}", scrub(&data, secret));
    Ok(code)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_controller_keys_do_not_leak_in_other_parts() {
        let s = scrub("option yacd_secret_key 'x!'\n{\"secret\":\"x!\"}\n", "x!");
        assert!(!s.contains("x!"));
        assert!(s.contains("yacd_secret_key 'MASKED'"));
    }
}
