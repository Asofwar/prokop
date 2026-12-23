//! One address and prefix parser for IPv4 and IPv6 predicates.
use super::decimal;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[derive(Clone)]
pub(super) struct Network {
    pub six: bool,
    pub prefix: u8,
    pub text: String,
    pub(super) bits: u128,
}
impl Network {
    fn mask(prefix: u8) -> u128 {
        u128::MAX
            .checked_shl(128 - u32::from(prefix))
            .unwrap_or_default()
    }
    pub fn parse(s: &str) -> Option<Self> {
        let input = s.trim();
        let (ip, prefix) = input
            .split_once('/')
            .map_or((input, None), |(addr, len)| (addr, Some(len)));
        let (six, width, num) = match ip.parse::<IpAddr>().ok()? {
            IpAddr::V4(addr) => (false, 32, u128::from(u32::from(addr)) << 96),
            IpAddr::V6(addr) => (true, 128, u128::from(addr)),
        };
        let prefix = match prefix {
            None => width,
            Some(s) if s.len() <= 3 && (s == "0" || !s.starts_with('0')) => {
                u8::try_from(decimal(s)?).ok()?
            }
            _ => return None,
        };
        if prefix > width {
            return None;
        }
        let bits = num & Self::mask(prefix);
        let addr = if six {
            Ipv6Addr::from(bits)
                .segments()
                .map(|v| format!("{v:x}"))
                .join(":")
        } else {
            Ipv4Addr::from((bits >> 96) as u32).to_string()
        };
        Some(Self {
            six,
            prefix,
            text: format!("{addr}/{prefix}"),
            bits,
        })
    }
    pub fn contains(&self, other: &Self) -> bool {
        self.six == other.six
            && self.prefix <= other.prefix
            && (other.bits & Self::mask(self.prefix)) == self.bits
    }
}

impl Network {
    fn last(&self) -> u128 {
        self.bits | !Self::mask(self.prefix)
    }
    /// Return the first intersecting range and whether the union covers
    /// the entire peer prefix. Adjacent /25s cover a /24, for example.
    pub fn coverage<'a>(&self, entries: &'a [(String, Self)]) -> (Option<&'a str>, bool) {
        let mut first = None;
        let mut pieces = vec![];
        for (name, net) in entries {
            if net.contains(self) {
                return (first.or(Some(name.as_str())), true);
            }
            if self.contains(net) {
                first.get_or_insert(name.as_str());
                pieces.push((net.bits, net.last()))
            }
        }
        pieces.sort_unstable();
        let mut next = self.bits;
        for (start, end) in pieces {
            if start > next {
                break;
            }
            if end >= self.last() {
                return (first, true);
            }
            next = next.max(end + 1);
        }
        (first, false)
    }
}
pub(super) fn mac(raw: &str) -> Option<String> {
    let mac = raw.trim().to_ascii_lowercase();
    if mac.len() != 17 {
        return None;
    }
    let delimiter = match mac.as_bytes()[2] {
        b':' => ':',
        b'-' => '-',
        _ => return None,
    };
    if !mac
        .split(delimiter)
        .all(|v| v.len() == 2 && v.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return None;
    }
    let mac = mac.replace('-', ":");
    (u8::from_str_radix(&mac[..2], 16).ok()? & 1 == 0 && mac != "00:00:00:00:00:00").then_some(mac)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disjoint_and_overlapping_peer_subnets() {
        for (net, entries, covered) in [
            ("192.0.2.0/24", vec!["192.0.2.128/25", "192.0.2.0/25"], true),
            (
                "192.0.2.0/24",
                vec!["192.0.2.0/25", "192.0.2.192/26"],
                false,
            ),
            ("::/0", vec!["::/1", "8000::/1"], true),
            ("::/0", vec!["::/1", "192.0.2.0/24"], false),
        ] {
            let parts = entries
                .iter()
                .map(|s| (s.to_string(), Network::parse(s).unwrap()))
                .collect::<Vec<_>>();
            let (matched, all) = Network::parse(net).unwrap().coverage(&parts);
            assert_eq!(matched, Some(entries[0]));
            assert_eq!(all, covered);
        }
    }
}
