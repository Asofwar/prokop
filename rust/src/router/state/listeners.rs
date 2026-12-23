//! Confirm the usual sing-box TCP listeners without materializing netstat's
//! full socket listing. A missing file, UDP-only listener or unusual config
//! falls back to the original check. No socket state survives a poll.
use super::*;
use std::{
    fmt::Write as _,
    io::BufReader,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

fn endpoint(addr: IpAddr, port: u16) -> String {
    // /proc/net/tcp{,6} prints each 32-bit address word in host byte order.
    let mut text = String::with_capacity(37);
    let mut word = |bytes| write!(text, "{:08X}", u32::from_ne_bytes(bytes)).unwrap();
    match addr {
        IpAddr::V4(ip) => word(ip.octets()),
        IpAddr::V6(ip) => ip
            .octets()
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .for_each(word),
    }
    write!(text, ":{port:04X}").unwrap();
    text
}

fn listening<const N: usize>(mut reader: impl BufRead, groups: &[&[&str]; N]) -> bool {
    let mut seen = [false; N];
    let mut line = String::new();
    // Linux emits TCP listeners first. Bound the work on busy routers.
    for _ in 0..256 {
        line.clear();
        if !matches!(reader.read_line(&mut line), Ok(1..)) {
            break;
        }
        let mut fields = line.split_ascii_whitespace();
        let Some(local) = fields.nth(1) else { continue };
        if fields.nth(1) != Some("0A") {
            continue;
        }
        for (hit, alternatives) in seen.iter_mut().zip(groups) {
            *hit |= alternatives.contains(&local);
        }
        if seen.iter().all(|hit| *hit) {
            return true;
        }
    }
    false
}

pub(super) fn ready() -> bool {
    let (Ok(port), Ok(dns)) = (
        env_or("SB_TPROXY_INBOUND_PORT", "1602").parse::<u16>(),
        dns_address().parse::<Ipv4Addr>(),
    ) else {
        return false;
    };
    let Ok(tcp) = fs::File::open("/proc/net/tcp") else {
        return false;
    };
    if !listening(
        BufReader::new(tcp),
        &[
            &[&endpoint(dns.into(), 53)],
            &[
                &endpoint(Ipv4Addr::UNSPECIFIED.into(), port),
                &endpoint(Ipv4Addr::LOCALHOST.into(), port),
            ],
        ],
    ) {
        return false;
    }
    if !ipv6_available() {
        return true;
    }
    let Ok(v6) = env_or("SB_TPROXY_INBOUND6_ADDRESS", "::1").parse::<Ipv6Addr>() else {
        return false;
    };
    fs::File::open("/proc/net/tcp6").is_ok_and(|f| {
        listening(
            BufReader::new(f),
            &[&[
                &endpoint(v6.into(), port),
                &endpoint(Ipv6Addr::UNSPECIFIED.into(), port),
            ]],
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_listening_local_endpoints_in_any_order() {
        let dns = endpoint("192.0.2.42".parse().unwrap(), 53);
        let tproxy = endpoint("0.0.0.0".parse().unwrap(), 1602);
        let loopback = endpoint("127.0.0.1".parse().unwrap(), 1602);
        #[cfg(target_endian = "little")]
        assert_eq!(dns, "2A0200C0:0035");
        assert_eq!(tproxy, "00000000:0642");
        let check = |s: &str| listening(s.as_bytes(), &[&[&dns], &[&tproxy, &loopback]]);
        for addr in [&tproxy, &loopback] {
            let line =
                format!("sl local_address rem_address st\n 0: {addr} 00000000:0000 0A rest\n");
            assert!(check(&format!("{line} 1: {dns} 00000000:0000 0A\n")));
            assert!(!check(&format!("{line} 1: {dns} 00000000:0000 01\n")));
            assert!(!check(&format!("{line} 1: 00000000:0000 {dns} 0A\n")));
            assert!(!check(&format!("{line} 1: {dns}0 00000000:0000 0A\n")));
            assert!(!check(&line));
        }
    }

    #[test]
    fn ipv6_uses_native_endian_words_and_accepts_wildcard() {
        let addr = endpoint("2001:db8::1".parse().unwrap(), 9999);
        let any = endpoint("::".parse().unwrap(), 9999);
        #[cfg(target_endian = "little")]
        assert_eq!(addr, "B80D0120000000000000000001000000:270F");
        for host in [&addr, &any] {
            assert!(listening(
                format!("0: {host} - 0A").as_bytes(),
                &[&[&addr, &any]]
            ));
        }
        assert!(!listening(&b"bad data\n"[..], &[&[&addr, &any]]));
    }
}
