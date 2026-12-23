use super::*;
use generator::dns::{host, Selection};
use std::net::{IpAddr, Ipv4Addr};

fn device(router: &Router, interface: &str) -> String {
    let address = router.text(SB, &["device-ipv4-address", interface], || {
        singbox::service::device(interface)
    });
    if !address.is_empty() {
        return address;
    }
    output(
        ip_command::read_only(),
        &["-4", "addr", "show", "dev", interface],
    )
    .lines()
    .find_map(|line| {
        let ip = line
            .trim()
            .strip_prefix("inet ")?
            .trim_start()
            .split_once('/')?
            .0;
        ip.parse::<Ipv4Addr>().ok().map(|addr| addr.to_string())
    })
    .unwrap_or_default()
}
fn available(router: &Router, cfg: &Value) -> bool {
    let responds = |ip: &str| {
        !ip.is_empty()
            && quiet(
                "dig",
                &[&format!("@{ip}"), "example.com", "+timeout=2", "+tries=1"],
            )
    };
    responds("127.0.0.1")
        || responds(&dns_address())
        || responds(&router.text(SB, &["service-listen-address"], || {
            singbox::service::listen(cfg, true)
        }))
        || cfg
            .opt("source_network_interfaces", "br-lan")
            .split_whitespace()
            .any(|i| responds(&device(router, i)))
}
fn resolve(name: &str, resolver: &str, timeout: u64, v6: bool) -> bool {
    if resolver.is_empty() || name.is_empty() {
        return false;
    }
    output(
        "dig",
        &[
            &format!("@{resolver}"),
            name,
            if v6 { "AAAA" } else { "A" },
            "+short",
            &format!("+timeout={timeout}"),
            "+tries=1",
        ],
    )
    .lines()
    .any(|s| {
        s.trim()
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_ipv6() == v6)
    })
}
pub(super) fn check(router: &Router) -> Result<Value> {
    let cfg = router.settings()?;
    let selection = read_json(failover::state_file());
    let active = Selection::load(&cfg, &selection, false)?;
    let main = &active.main[active.main_index];
    let boot = &active.boot[active.boot_index];
    let timeout = failover::interval(&cfg, "dns_check_timeout", 2);
    // A reply from TEST-NET-1 means some intermediary answered instead.
    let interception = command(
        "dig",
        &[
            "@192.0.2.1",
            "example.com",
            "A",
            &format!("+timeout={timeout}"),
            "+tries=1",
        ],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .spawn();
    let v6 = cfg["dns_strategy"] == "ipv6_only";
    let alive = if active.multiple() {
        failover::probe(&cfg, "active", 0, timeout)
    } else {
        resolve("example.com", &dns_address(), timeout, v6)
    };
    let local = available(router, &cfg);
    let name = host(main);
    let required = name.parse::<IpAddr>().is_err();
    let ready = required
        && !boot.is_empty()
        && if active.boot.len() > 1 {
            failover::probe(&cfg, "bootstrap", active.boot_index, timeout)
        } else {
            resolve(
                if name.is_empty() { "example.com" } else { name },
                boot,
                timeout,
                v6,
            )
        };
    let complete = router.check("dns/apply", &["default-config-complete"]);
    let intercepted = interception
        .and_then(|c| c.wait_with_output())
        .is_ok_and(|r| {
            r.status.success() && String::from_utf8_lossy(&r.stdout).contains("->>HEADER<<-")
        });
    let mut data = json!({
        "dns_type":cfg.s("dns_type"),"dns_server":status::mask::dns(main),
        "dns_server_index":active.main_index,"dns_server_count":active.main.len(),
        "dns_status":u8::from(alive),"dns_on_router":u8::from(local),
        "bootstrap_dns_server":status::mask::dns(boot),
        "bootstrap_dns_server_index":active.boot_index,"bootstrap_dns_server_count":active.boot.len(),
        "bootstrap_dns_status":u8::from(ready),"bootstrap_dns_required":u8::from(required),
        "dhcp_config_status":u8::from(complete),"dont_touch_dhcp":u8::from(cfg.on("dont_touch_dhcp")),
        "dns_interception":u8::from(intercepted)
    });
    let progress = failover::recovery_status(router, &cfg, &selection);
    if progress.is_object() {
        data["dns_recovery"] = progress;
    }
    Ok(data)
}
