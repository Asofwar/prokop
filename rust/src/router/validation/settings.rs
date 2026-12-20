use super::*;
use std::collections::HashMap;

const TAILSCALE: u32 = 0x00ff0000;

// The common high bits are fixed. Below the highest changing bit every
// position is set somewhere in this interval, even if both ends are clear.
fn range_bits(base: u32, size: u32) -> Option<u32> {
    if size == 0 {
        return Some(0);
    }
    let last = base.checked_add(size)?;
    let first = base + 1;
    let bits = u32::MAX
        .checked_shr((first ^ last).leading_zeros())
        .unwrap_or(0);
    Some(first | bits)
}
fn marks(c: &Value) -> Check {
    let f = c.s("NFT_FAKEIP_MARK");
    let o = c.s("NFT_OUTBOUND_MARK");
    let (Some(fake), Some(out)) = (num(&f), num(&o)) else {
        return Err("Prokop marks contain invalid numeric constants. Aborted.".into());
    };
    for (v, label) in [(fake, "FakeIP"), (out, "Outbound")] {
        if v & TAILSCALE != 0 {
            return Err(format!(
                "{label} mark overlaps Tailscale fwmark mask 0x00ff0000. Aborted."
            ));
        }
    }
    let mut ranges = Vec::new();
    for label in ["Zapret", "Zapret2"] {
        let prefix = label.to_ascii_uppercase();
        let bits = num(&c.s(&format!("{prefix}_ROUTE_MARK_BASE")))
            .zip(num(&c.s(&format!("{prefix}_QUEUE_RANGE_SIZE"))))
            .and_then(|(base, size)| range_bits(base, size))
            .ok_or_else(|| {
                format!("{label} route mark range contains invalid numeric constants. Aborted.")
            })?;
        if bits & fake != 0 {
            return Err(format!(
                "{label} route mark range overlaps FakeIP mark {f}. Aborted."
            ));
        }
        if bits & out != 0 {
            return Err(format!(
                "{label} route mark range overlaps outbound mark {o}. Aborted."
            ));
        }
        ranges.push((bits, label));
    }
    for (bits, label) in ranges {
        if bits & TAILSCALE != 0 {
            return Err(format!(
                "{label} route mark range overlaps Tailscale fwmark mask 0x00ff0000. Aborted."
            ));
        }
    }
    Ok(())
}
pub(super) fn network(s: &Value, c: &Value) -> Check {
    marks(c)?;
    for v in s
        .opt("source_network_interfaces", "br-lan")
        .split_ascii_whitespace()
    {
        if !nft::valid_iface(v) {
            return Err(format!("Invalid source network interface '{v}'. Use interface names such as br-lan, lan@1 or wg*. Aborted."));
        }
    }
    for v in list(s, "intercept_client_dns_exclude") {
        if !crate::ip::nft(&v) || crate::ip::list_family(&v).is_none() {
            return Err(format!("Invalid address '{v}' in the addresses excluded from client DNS interception. Use an IPv4 or IPv6 address or subnet. Aborted."));
        }
    }
    Ok(())
}
fn interval(value: &str, key: &str) {
    if check_seconds(value).is_some_and(|n| n < 3600.) {
        log("warn",&format!("Interval settings.{key} '{value}' is shorter than 1h, the minimum for automatic updates; they run every hour. Updates started by hand always run"));
    }
}
pub(super) fn updates(s: &Value) -> Check {
    if s.on("component_update_check_enabled") {
        interval(
            &s.opt("component_update_check_interval", "1d"),
            "component_update_check_interval",
        );
    }
    if s.flag("list_update_enabled", true) {
        let raw = s.s("update_interval");
        let value = if raw.is_empty() { "1d" } else { &raw };
        required(value, "settings.update_interval")?;
        interval(value, "update_interval");
    }
    let value = s.s("latency_test_url");
    url(
        if value.is_empty() {
            "https://www.gstatic.com/generate_204"
        } else {
            &value
        },
        "settings.latency_test_url",
    )
}
pub(super) fn ports(s: &Value, rules: &[Value]) -> Check {
    let secret = s.s("yacd_secret_key");
    if secret.trim().is_empty() {
        return Err("Clash API secret (settings.yacd_secret_key) must not be empty: the controller would accept unauthenticated requests. Aborted.".into());
    }
    if secret.trim().bytes().any(|b| b.is_ascii_control()) {
        return Err("Clash API secret (settings.yacd_secret_key) must not contain control characters. Aborted.".into());
    }
    let mut taken = HashMap::new();
    if s.on("direct_proxy_enabled") {
        taken.insert(
            s.opt("direct_proxy_port", "2080").trim().to_string(),
            "the direct proxy".to_string(),
        );
    }
    for section in rules
        .iter()
        .filter(|s| s.flag("enabled", true) && s.on("mixed_proxy_enabled"))
    {
        let name = section.s(".name");
        let raw = section.s("mixed_proxy_port");
        let port = raw.trim();
        let owner = match port {
            "22" => "SSH",
            "53" => "DNS",
            "80" => "LuCI (HTTP)",
            "443" => "LuCI (HTTPS)",
            "1602" => "the Prokop transparent proxy",
            "1603" => "the Prokop DNS of devices",
            "1604" => "the Prokop device policy DNS",
            "9090" => "the Clash API",
            _ => taken.get(port).map_or("", String::as_str),
        };
        if !owner.is_empty() {
            return Err(format!("Mixed proxy port {port} of rule '{name}' is already used by {owner}. Choose another port. Aborted."));
        }
        taken.insert(
            port.to_string(),
            format!("the mixed proxy of rule '{name}'"),
        );
    }
    let delay = s.s("badwan_reload_delay");
    if !delay.trim().is_empty() && (delay.trim().len() > 9 || decimal(delay.trim()).is_none()) {
        log("warn",&format!("Interface Monitoring Delay (badwan_reload_delay) '{delay}' is not a whole number of milliseconds; Prokop waits the default 2000 ms instead. Set a number from 0 to 60000 on the Settings page"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn constant_time_ranges_match_enumeration() {
        for start in [0, 1, 63, 254, 0x7fffffc0, 0xfffffe00] {
            let mut mask = 0;
            for size in 0..=255 {
                if size > 0 {
                    mask |= start + size;
                }
                assert_eq!(range_bits(start, size), Some(mask));
            }
        }
        assert_eq!(range_bits(0, u32::MAX), Some(u32::MAX));
        assert_eq!(range_bits(1, u32::MAX), None);
    }
}
