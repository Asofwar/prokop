//! Address spelling and acceptance rules of core/ip.uc. The mixed-list
//! splitter accepts decimal IPv4 with leading zeros. nft requires strict
//! octets, but accepts a trailing dot on a bare IPv4 address.
use std::net::{Ipv4Addr, Ipv6Addr};

fn decimal(s: &str, strict: bool) -> Option<u8> {
    if strict && s.len() > 1 && s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn v4(s: &str, strict: bool) -> bool {
    if strict {
        return s.parse::<Ipv4Addr>().is_ok();
    }
    let mut parts = s.split('.');
    (0..4).all(|_| parts.next().and_then(|v| decimal(v, false)).is_some()) && parts.next().is_none()
}

fn hextets(s: &str) -> Option<usize> {
    if s.is_empty() {
        return Some(0);
    }
    let mut parts = s.split(':').peekable();
    let mut n = 0;
    while let Some(piece) = parts.next() {
        if piece.contains('.') && parts.peek().is_none() && v4(piece, false) {
            n += 2;
        } else if (1..=4).contains(&piece.len()) && piece.bytes().all(|b| b.is_ascii_hexdigit()) {
            n += 1;
        } else {
            return None;
        }
        if n > 8 {
            return None;
        }
    }
    Some(n)
}

fn v6(s: &str) -> bool {
    if !s.contains('.') {
        return s.parse::<Ipv6Addr>().is_ok();
    }
    match s.split_once("::") {
        Some((left, right)) => {
            !right.contains("::")
                && matches!((hextets(left),hextets(right)),(Some(l),Some(r)) if l+r<8)
        }
        None => hextets(s) == Some(8),
    }
}

fn family(s: &str, strict: bool) -> Option<u8> {
    let (host, prefix) = s.split_once('/').map_or((s, None), |(a, p)| (a, Some(p)));
    let ipv6 = host.contains(':');
    if let Some(p) = prefix {
        if decimal(p, strict && !ipv6)? > if ipv6 { 128 } else { 32 } {
            return None;
        }
    }
    if ipv6 {
        v6(host).then_some(6)
    } else {
        v4(host, strict).then_some(4)
    }
}

pub(super) fn list_family(s: &str) -> Option<u8> {
    family(s, false)
}

pub(super) fn nft(s: &str) -> bool {
    if let Some(host) = s.strip_suffix('.') {
        return v4(host, true);
    }
    family(s, true).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spelling_depends_on_consumer() {
        for s in ["192.000.002.1", "192.0.2.1/01"] {
            assert_eq!(list_family(s), Some(4));
            assert!(!nft(s));
        }
        assert_eq!(list_family("192.0.2.1."), None);
        assert!(nft("192.0.2.1."));
        for s in [
            "::ffff:192.0.2.1",
            "::ffff:192.000.002.001/0128",
            "::/00",
            "2001:db8::1/128",
        ] {
            assert_eq!(list_family(s), Some(6));
            assert!(nft(s));
        }
        for s in [
            "::/129",
            "::1/",
            "::1/+5",
            "::ffff:192.0.2.256",
            "::ffff:192.0.2.1::",
            "1.2.3.4/0/0",
        ] {
            assert_eq!(list_family(s), None);
            assert!(!nft(s));
        }
    }
}
