//! Read-only nftables probe. A fresh socket and a single GETTABLE avoid
//! starting nft and enumerating the chains and sets on every status poll.
//! Only a positive kernel reply is authoritative. Everything else, including
//! ENOENT and permission errors, leaves the decision to the existing nft path.
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

const SUBSYS: u16 = (libc::NFNL_SUBSYS_NFTABLES as u16) << 8;
const GET: u16 = SUBSYS | libc::NFT_MSG_GETTABLE as u16;
const NEW: u16 = SUBSYS | libc::NFT_MSG_NEWTABLE as u16;
const INET: u8 = libc::NFPROTO_INET as u8;
const NAME: u16 = 1; // NFTA_TABLE_NAME, linux/netfilter/nf_tables.h
const SEQ: [u8; 4] = 1_u32.to_ne_bytes();

// nlmsghdr, nfgenmsg and an aligned, NUL-terminated NFTA_TABLE_NAME.
// Write fields explicitly to avoid casting byte slices to aligned structs.
fn request(name: &str) -> Option<Vec<u8>> {
    if name.is_empty() || name.len() >= libc::NFT_TABLE_MAXNAMELEN as usize || name.contains('\0') {
        return None;
    }
    let attr = 4 + name.len() + 1;
    let len = 20 + attr.next_multiple_of(4);
    let mut msg = vec![0; len];
    msg[..4].copy_from_slice(&(len as u32).to_ne_bytes());
    msg[4..6].copy_from_slice(&GET.to_ne_bytes());
    msg[6..8].copy_from_slice(&(libc::NLM_F_REQUEST as u16).to_ne_bytes());
    msg[8..12].copy_from_slice(&SEQ);
    msg[16] = INET;
    msg[20..22].copy_from_slice(&(attr as u16).to_ne_bytes());
    msg[22..24].copy_from_slice(&NAME.to_ne_bytes());
    msg[24..24 + name.len()].copy_from_slice(name.as_bytes());
    Some(msg)
}

fn confirmed(msg: &[u8], name: &str) -> bool {
    if msg.len() < 20
        || msg[..4] != (msg.len() as u32).to_ne_bytes()
        || msg[4..6] != NEW.to_ne_bytes()
        || msg[8..12] != SEQ
        || msg[16..18] != [INET, libc::NFNETLINK_V0 as u8]
    {
        return false;
    }
    let mut attrs = &msg[20..];
    let mut found = false;
    while attrs.len() >= 4 {
        let len = u16::from_ne_bytes([attrs[0], attrs[1]]) as usize;
        let step = len.next_multiple_of(4);
        if len < 4 || step > attrs.len() {
            return false;
        }
        if attrs[2..4] == NAME.to_ne_bytes() {
            if found || attrs[4..len].strip_suffix(&[0]) != Some(name.as_bytes()) {
                return false;
            }
            found = true;
        }
        attrs = &attrs[step..];
    }
    found && attrs.is_empty()
}

pub fn inet_table_confirmed(name: &str) -> bool {
    let Some(msg) = request(name) else {
        return false;
    };
    let flags = libc::SOCK_RAW | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK;
    // SAFETY: socket takes scalar arguments. Take ownership exactly once on success.
    let raw = unsafe { libc::socket(libc::AF_NETLINK, flags, libc::NETLINK_NETFILTER) };
    if raw < 0 {
        return false;
    }
    // SAFETY: raw is the newly created socket above, and is not shared.
    let socket = unsafe { OwnedFd::from_raw_fd(raw) };
    let fd = socket.as_raw_fd();
    // SAFETY: sockaddr_nl contains integers. Port and groups zero select the kernel.
    let mut peer: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    peer.nl_family = libc::AF_NETLINK as _;
    let size = size_of::<libc::sockaddr_nl>() as libc::socklen_t;
    // SAFETY: both input buffers are live for the duration of sendto.
    let sent = unsafe {
        libc::sendto(
            fd,
            msg.as_ptr().cast(),
            msg.len(),
            0,
            (&raw const peer).cast(),
            size,
        )
    };
    if sent != msg.len() as isize {
        return false;
    }
    let mut poll = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: poll points at one initialized pollfd. Never wait indefinitely.
    if unsafe { libc::poll(&mut poll, 1, 50) } != 1 {
        return false;
    }
    let mut buf = [0; 2048];
    let mut len = size;
    // SAFETY: both output buffers and addrlen are writable. MSG_TRUNC reports
    // the original size, so reject oversized datagrams before slicing.
    let n = unsafe {
        libc::recvfrom(
            fd,
            buf.as_mut_ptr().cast(),
            buf.len(),
            libc::MSG_TRUNC,
            (&raw mut peer).cast(),
            &mut len,
        )
    };
    n > 0
        && (n as usize) <= buf.len()
        && len == size
        && peer.nl_family == libc::AF_NETLINK as libc::sa_family_t
        && peer.nl_pid == 0
        && peer.nl_groups == 0
        && confirmed(&buf[..n as usize], name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_for_one_inet_table_by_name() {
        let msg = request("fw4").unwrap();
        assert_eq!(msg.len(), 28);
        assert_eq!(msg[..4], 28_u32.to_ne_bytes());
        assert_eq!(msg[4..6], 0x0a01_u16.to_ne_bytes());
        assert_eq!(msg[6..8], 1_u16.to_ne_bytes());
        assert_eq!(msg[16..20], [1, 0, 0, 0]);
        assert_eq!(msg[20..22], 8_u16.to_ne_bytes());
        assert_eq!(msg[22..24], 1_u16.to_ne_bytes());
        assert_eq!(&msg[24..], b"fw4\0");
        let padded = request("ab").unwrap();
        assert_eq!(padded[20..22], 7_u16.to_ne_bytes());
        assert_eq!(&padded[24..], b"ab\0\0");
        assert!(request("").is_none());
        assert!(request("fw4\0extra").is_none());
        assert!(request(&"x".repeat(256)).is_none());
    }

    #[test]
    fn only_confirm_the_requested_table_in_an_intact_reply() {
        let mut msg = request("ProkopTable").unwrap();
        assert!(!confirmed(&msg, "ProkopTable"));
        msg[4..6].copy_from_slice(&0x0a00_u16.to_ne_bytes());
        msg[6..8].fill(0);
        assert!(confirmed(&msg, "ProkopTable"));
        assert!(!confirmed(&msg, "Prokop"));
        for i in 0..msg.len() {
            assert!(!confirmed(&msg[..i], "ProkopTable"));
        }
        for i in [0, 4, 8, 16, 17, 20, 22, 24, 35] {
            let mut bad = msg.clone();
            bad[i] ^= 0xff;
            assert!(!confirmed(&bad, "ProkopTable"));
        }
        let mut attr = vec![0; 8];
        attr[..2].copy_from_slice(&5_u16.to_ne_bytes());
        attr[2..4].copy_from_slice(&2_u16.to_ne_bytes());
        msg.splice(20..20, attr);
        let len = msg.len() as u32;
        msg[..4].copy_from_slice(&len.to_ne_bytes());
        assert!(confirmed(&msg, "ProkopTable"));
        msg[20..22].fill(0);
        assert!(!confirmed(&msg, "ProkopTable"));
    }
}
