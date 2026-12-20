use super::*;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::os::unix::fs::DirBuilderExt;
pub(super) fn show_masked(mut data: Value) {
    status::mask::sing_box(&mut data);
    println!("{}", json_text(&data))
}
struct Probe(PathBuf);
impl Drop for Probe {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
pub(super) fn proxy(router: &Router) -> Result<u8> {
    if which("sing-box").is_none() {
        return Ok(problem("sing-box is not installed", false));
    }
    let path = router.settings()?.s("config_path");
    if !exists(&path) {
        return Ok(problem("Configuration file not found", false));
    }
    progress("Checking sing-box configuration...");
    let check = Temp::new()?;
    if singbox::check(&path, &check.0)?.0 != 0 {
        return Ok(problem("Invalid configuration", false));
    }
    let config = read_json(&path);
    show_masked(config.clone());
    progress("Checking proxy connection...");
    let c = constants(router)?;
    let root = PathBuf::from(c.s("TMP_SING_BOX_FOLDER"));
    fs::create_dir_all(&root)?;
    let path = root.join(format!("check-proxy-{}", stamp()));
    fs::DirBuilder::new().mode(0o700).create(&path)?;
    let probe = Probe(path);
    let path = probe.0.join("config.json");
    let config = status::proxy_config(config, &probe.0.join("cache.db").to_string_lossy());
    if private_json(&path, &config).is_err() {
        return Ok(problem("Failed to prepare temporary configuration", false));
    }
    let tag = status::outbound(&config, &c.s("CHECK_PROXY_IP_DOMAIN"));
    for _ in 0..5 {
        let mut cmd = command("sing-box", &["tools", "fetch", "ifconfig.me", "-c"]);
        cmd.arg(&path)
            .arg("-D")
            .arg(&probe.0)
            .arg("--disable-color");
        if let Some(tag) = tag.filter(|s| !s.is_empty()) {
            cmd.args(["-o", tag]);
        }
        let response = payload(&mut cmd);
        if status::retryable(&response) {
            continue;
        }
        if let Some(ip) = status::mask::response(&response) {
            progress(&format!("{ip} - should match proxy IP"));
            return Ok(0);
        }
    }
    Ok(problem(
        "Failed to get valid IP address after 5 attempts",
        false,
    ))
}

pub(super) fn statistics(c: &Value) {
    let table = c.s("NFT_TABLE_NAME");
    let listed = parsed(&output("nft", &["-j", "list", "sets", "inet"]));
    let custom = listed
        .items("nftables")
        .iter()
        .filter(|r| r["set"]["table"] == table)
        .map(|r| r["set"].s("name"))
        .filter(|s| s.starts_with("prokop_rule_"));
    let shared = [
        "NFT_COMMON_SET_NAME",
        "NFT_PORT_SET_NAME",
        "NFT_IP_PORT_SET_NAME",
        "NFT_INTERFACE_SET_NAME",
        "NFT_DISCORD_SET_NAME",
        "NFT_LOCALV4_SET_NAME",
    ]
    .map(|key| c.s(key));
    for name in custom.chain(shared.iter().cloned()) {
        let Some(raw) = capture(&mut command(
            "nft",
            &["-j", "list", "set", "inet", &table, &name],
        )) else {
            continue;
        };
        let size = status::set_size(&parsed(&raw));
        if size > 0 || !shared.contains(&name) || name == shared[3] || name == shared[5] {
            println!("- {name}: {size} elements")
        }
    }
}
pub(super) fn nft(router: &Router) -> Result<u8> {
    if which("nft").is_none() {
        return Ok(problem("nft is not installed", false));
    }
    let c = constants(router)?;
    let table = c.s("NFT_TABLE_NAME");
    progress(&format!("Checking {table} rules..."));
    let Some(data) = capture(&mut command("nft", &["list", "table", "inet", &table])) else {
        return Ok(problem(&format!("❌ {table} not found"), false));
    };
    let rows = router
        .cursor()?
        .ask(json!(["section_objects", uci::package(), "section"]))?;
    if values(&rows).iter().any(|s| {
        s.on("domain_list_enabled")
            && s.list("domain_list")
                .iter()
                .any(|l| matches!(l.as_str(), "hetzner" | "ovh"))
    }) {
        progress("Sets statistics:");
        statistics(&c);
        progress("Chain configurations:");
        status::chains(&data, &["mangle", "proxy"]);
    } else {
        progress("Sets configuration:");
        print!("{data}")
    }
    progress("NFT check completed");
    Ok(0)
}
pub(super) fn nft_rules(c: &Value) -> Value {
    let probes = ["CHECK_PROXY_IP_DOMAIN", "FAKEIP_TEST_DOMAIN"].map(|key| {
        let url = format!("https://{}/check", c.s(key));
        command("curl", &["-q", "-m", "3", "-s", &url])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    });
    for mut probe in probes.into_iter().flatten() {
        let _ = probe.wait();
    }
    pause();
    let table = c.s("NFT_TABLE_NAME");
    let found = quiet("nft", &["list", "table", "inet", &table]);
    let chain = |name: &str, mark: bool| {
        if !found {
            return None;
        }
        capture(&mut command(
            "nft",
            &["list", "chain", "inet", &table, name],
        ))
        .map(|s| status::counters(&s, mark))
    };
    let mangle = chain("mangle", false).unwrap_or_default();
    let out = chain("mangle_output", true)
        .map(|a| {
            let b = chain("priority_output_rules", true).unwrap_or_default();
            (a.0 || b.0, a.1 || b.1)
        })
        .unwrap_or_default();
    let proxy = chain("proxy", false).unwrap_or_default();
    let other = output("nft", &["list", "tables"]).lines().any(|line| {
        let mut words = line.split_whitespace().skip(1);
        let (Some(family), Some(name)) = (words.next(), words.next()) else {
            return false;
        };
        name != table
            && !name.starts_with("Prokop")
            && output("nft", &["list", "table", family, name]).contains("meta mark set")
    });
    json!({
        "table_exist":u8::from(found),
        "rules_mangle_exist":u8::from(mangle.0),"rules_mangle_counters":u8::from(mangle.1),
        "rules_mangle_output_exist":u8::from(out.0),"rules_mangle_output_counters":u8::from(out.1),
        "rules_proxy_exist":u8::from(proxy.0),"rules_proxy_counters":u8::from(proxy.1),
        "rules_other_mark_exist":u8::from(other)
    })
}

pub(super) fn ports_fixture(_router: &Router) -> Result<u8> {
    Ok(u8::from(!state::standard_ports(&input())))
}
pub(super) fn singbox(router: &Router) -> Result<Value> {
    let installed = which("sing-box").is_some();
    let version = if installed {
        module(router, "singbox/runtime", &["version"])
    } else {
        String::new()
    };
    let version = version.strip_prefix('v').unwrap_or(&version);
    let extended = installed
        && (silent(&mut router.module("singbox/runtime", &["marker-is", "extended-compressed"]))
            || !version.is_empty()
                && silent(&mut router.module("singbox/runtime", &["is-extended", version])));
    let valid = !version.is_empty() && !core::version_compare(version, "1.12.4").is_lt();
    let init = "/etc/init.d/sing-box";
    let service = exists(init);
    let running = quiet("pgrep", &["-x", "sing-box"])
        || quiet("pgrep", &["-f", "^/usr/bin/sing-box[[:space:]]"]);
    Ok(json!({
        "sing_box_installed":u8::from(installed),"sing_box_version_ok":u8::from(valid),
        "sing_box_extended":u8::from(extended),"sing_box_service_exist":u8::from(service),
        "sing_box_autostart_disabled":u8::from(service&&!quiet(init,&["enabled"])),
        "sing_box_process_running":u8::from(running),
        "sing_box_ports_listening":u8::from(state::standard_ports(&output("netstat",&["-ln"])))
    }))
}
pub(super) fn fakeip(router: &Router) -> Result<Value> {
    let c = constants(router)?;
    let dig = |record: &str| {
        output(
            "dig",
            &[
                "+short",
                &format!("@{}", c.s("SB_DNS_INBOUND_ADDRESS")),
                &c.s("FAKEIP_TEST_DOMAIN"),
                record,
                "+timeout=2",
                "+tries=1",
            ],
        )
    };
    let ip = dig("A")
        .lines()
        .map(str::trim)
        .find(|s| s.parse::<Ipv4Addr>().is_ok())
        .unwrap_or_default()
        .to_owned();
    let ip6 = dig("AAAA")
        .lines()
        .map(str::trim)
        .find(|s| s.parse::<Ipv6Addr>().is_ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let fake = routing::fakeip(&ip)
        || ip6
            .parse::<Ipv6Addr>()
            .is_ok_and(|ip| ip.segments()[0] & 0xffc0 == 0xfc00);
    Ok(json!({"fakeip":fake,"IP":if ip.is_empty(){&ip6}else{&ip},"IPv4":ip,"IPv6":ip6}))
}
