use super::*;
use serde::{Deserialize, Deserializer};
use std::io::BufReader;

#[derive(Deserialize)]
pub(super) struct Listing {
    nftables: Vec<Item>,
}
#[derive(Deserialize)]
struct Item {
    set: Option<Set>,
}
#[derive(Deserialize)]
struct Set {
    name: String,
    table: String,
    #[serde(default)]
    elem: Vec<Counter>,
}
pub(super) struct Counter {
    pub address: String,
    pub packets: u64,
    bytes: u64,
}
// Dynamic sets have nested counter expressions, the interface set can
// also contain strings and prefix objects. Only keep the counter fields.
impl<'de> Deserialize<'de> for Counter {
    fn deserialize<D: Deserializer<'de>>(de: D) -> std::result::Result<Self, D::Error> {
        let v = Value::deserialize(de)?;
        let entry = &v["elem"];
        let count = &entry["counter"];
        Ok(Self {
            address: if count.is_object() {
                entry.s("val")
            } else {
                String::new()
            },
            packets: count["packets"].as_u64().unwrap_or_default(),
            bytes: count["bytes"].as_u64().unwrap_or_default(),
        })
    }
}
#[derive(Default)]
struct Device {
    tx_bytes: u64,
    rx_bytes: u64,
    tx_packets: u64,
    rx_packets: u64,
}
impl Device {
    fn total(&self) -> u128 {
        u128::from(self.rx_bytes) + u128::from(self.tx_bytes)
    }
}
fn broadcasts() -> HashSet<String> {
    values(&parsed(&output(
        ip_command::read_only(),
        &["-j", "-4", "addr", "show"],
    )))
    .iter()
    .flat_map(|v| v.items("addr_info"))
    .filter_map(|info| info["broadcast"].as_str().map(str::to_string))
    .collect()
}
fn neighbours() -> HashMap<String, String> {
    let mut entries = HashMap::new();
    for item in values(&parsed(&output(
        ip_command::read_only(),
        &["-j", "neigh", "show"],
    ))) {
        let mac = item.s("lladdr").to_ascii_lowercase();
        if mac.len() == 17
            && mac
                .split(':')
                .all(|v| v.len() == 2 && v.bytes().all(|b| b.is_ascii_hexdigit()))
            && mac != "00:00:00:00:00:00"
            && !item
                .items("state")
                .iter()
                .any(|s| s == "FAILED" || s == "INCOMPLETE")
        {
            entries.insert(item.s("dst").to_ascii_lowercase(), mac);
        }
    }
    entries
}
impl Listing {
    pub fn read() -> Option<Self> {
        let mut child = command("nft", &["-j", "list", "table", "inet", TABLE])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let data = child
            .stdout
            .take()
            .and_then(|out| serde_json::from_reader(BufReader::new(out)).ok());
        if child.wait().ok()?.success() {
            data
        } else {
            None
        }
    }
    fn sets(&self) -> impl Iterator<Item = (&Set, u8, usize)> {
        self.nftables.iter().filter_map(|item| {
            let set = item.set.as_ref().filter(|s| s.table == TABLE)?;
            let (_, family, limit) = SETS.iter().find(|(name, _, _)| set.name == *name)?;
            Some((set, *family, *limit))
        })
    }
    pub fn each<'a>(&'a self, mut visit: impl FnMut(&str, IpAddr, &'a Counter)) {
        for (set, family, _) in self.sets() {
            for item in &set.elem {
                if let Ok(ip) = item.address.parse::<IpAddr>() {
                    if (family == 4) == ip.is_ipv4() {
                        visit(&set.name, ip, item)
                    }
                }
            }
        }
    }
    pub fn report(&self, result: &mut Value) {
        let broadcasts = broadcasts();
        let macs = neighbours();
        let mut devices = HashMap::<&str, Device>::new();
        self.each(|set, ip, item| {
            let addr = &item.address;
            if ip.is_multicast() || ip.is_loopback() || ip.is_unspecified() {
                return;
            }
            match ip {
                IpAddr::V4(v) if v.is_broadcast() || broadcasts.contains(addr) => return,
                IpAddr::V6(v)
                    if v.is_unicast_link_local()
                        && !macs.contains_key(&addr.to_ascii_lowercase()) =>
                {
                    return
                }
                _ => (),
            }
            let d = devices.entry(addr).or_default();
            let (bytes, packets) = if set.starts_with("tx") {
                (&mut d.tx_bytes, &mut d.tx_packets)
            } else {
                (&mut d.rx_bytes, &mut d.rx_packets)
            };
            *bytes = bytes.saturating_add(item.bytes);
            *packets = packets.saturating_add(item.packets);
        });
        let mut rows = devices.into_iter().collect::<Vec<_>>();
        result["total_devices"] = rows.len().into();
        result["truncated"] = (rows.len() > 200).into();
        let order = |a: &(&str, Device), b: &(&str, Device)| {
            b.1.total().cmp(&a.1.total()).then(a.0.cmp(b.0))
        };
        if rows.len() > 200 {
            rows.select_nth_unstable_by(200, order);
            rows.truncate(200)
        }
        rows.sort_unstable_by(order);
        for (address, d) in rows {
            let mut row = json!({"address":address,"family":if address.contains(':'){6}else{4},"tx_bytes":d.tx_bytes,"tx_packets":d.tx_packets,"rx_bytes":d.rx_bytes,"rx_packets":d.rx_packets});
            if let Some(mac) = macs.get(&address.to_ascii_lowercase()) {
                row["mac"] = mac.as_str().into()
            }
            array(&mut result["devices"]).push(row);
        }
        for (set, _, limit) in self.sets() {
            if set.elem.len() >= limit && !result.items("full").iter().any(|v| v == &set.name) {
                array(&mut result["full"]).push(set.name.as_str().into())
            }
        }
    }
}
