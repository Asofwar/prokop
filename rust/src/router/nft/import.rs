//! Bounded tmpfs cache. Never apply malformed cached text as an nft command.
use super::*;
use crate::{files, ruleset};
use std::time::{Duration, SystemTime};

fn cache_path(file: &str, r: &Rule<'_>, size: usize) -> Option<PathBuf> {
    if r.ports.len() > 64 {
        return None;
    }
    let dir = env_or(
        "PROKOP_NFT_SUBNET_CACHE_DIR",
        "/var/run/prokop/nft-subnet-cache",
    );
    let filter = if r.ports.is_empty() {
        "all"
    } else {
        r.ports.as_str()
    };
    let hash = hash_file(file)?;
    Some(Path::new(&dir).join(format!("v3-{}-{hash}-{size}-{filter}.json", r.policy)))
}

fn cached(path: &Path) -> Option<Value> {
    let value = read_json(path);
    for key in ["unscoped", "scoped"] {
        let part = value.get(key)?;
        if part.is_null() {
            continue;
        }
        for family in ["v4", "v6"] {
            let batch = &part[family];
            batch["invalid"].as_array()?;
            for row in batch["chunks"].as_array()? {
                let (count, body) = row.as_str()?.split_once('\t')?;
                if body.is_empty()
                    || count.parse::<usize>().ok()? != body.split(',').count()
                    || !body
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() || b"-.:,/ ".contains(&b))
                {
                    return None;
                }
            }
        }
    }
    let _ = fs::File::open(path).and_then(|f| f.set_modified(SystemTime::now()));
    Some(value)
}
fn store(path: &Path, data: &Value) -> io::Result<()> {
    let max = env_or("PROKOP_NFT_SUBNET_CACHE_MAX_BYTES", "4194304")
        .parse::<u64>()
        .unwrap_or(4194304);
    let bytes = json_text(data);
    let mut size = bytes.len() as u64;
    if size > max {
        return Ok(());
    }
    ensure_parent(path)?;
    let mut entries = Vec::new();
    for entry in fs::read_dir(
        path.parent()
            .ok_or_else(|| io::Error::other("bad cache path"))?,
    )? {
        let item = entry?.path();
        if item == path || !item.extension().is_some_and(|s| s == "json") {
            continue;
        }
        if let Ok(info) = item.symlink_metadata() {
            if !info.is_file() {
                continue;
            }
            size = size.saturating_add(info.len());
            entries.push((info.modified()?, info.len(), item));
        }
    }
    let mut count = entries.len() + 1;
    entries.sort_by_key(|item| item.0);
    let mut evict = Vec::new();
    for (modified, len, item) in entries {
        if size <= max && count <= 32 {
            break;
        }
        if modified
            .elapsed()
            .is_ok_and(|age| age < Duration::from_secs(600))
        {
            continue;
        }
        evict.push(item);
        size -= len;
        count -= 1;
    }
    if size <= max && count <= 32 {
        for old in evict {
            fs::remove_file(old)?;
        }
        replace(path, bytes.as_bytes(), 0o600)?;
    }
    Ok(())
}

fn from_file(path: &str, kind: &str, size: usize) -> Result<Value> {
    let mut data = files::chunks(path.as_ref(), kind, size, None).map_err(|_| failed())?;
    Ok(json!({"v4":data["v4"].take(),"v6":data["v6"].take()}))
}

fn extract(r: &Rule<'_>, path: &str, size: usize, output: Option<[&str; 2]>) -> Result<Value> {
    let mut ports = Vec::new();
    let mut ranges = Vec::new();
    for item in r.ports.split(',') {
        if let Ok(port) = item.parse::<u16>() {
            ports.push(port);
        } else if item.contains('-') {
            ranges.push(item.replace('-', ":"));
        }
    }
    let data = ruleset::nft(&read_json(path), r.policy, &json!(ports), &json!(ranges))
        .map_err(|_| failed())?;
    let mut prepared = json!({"unscoped":null,"scoped":null});
    for (key, kind, i) in [("unscoped", "ips", 0), ("scoped", "ip-ports", 1)] {
        let text = data[key].as_str().ok_or_else(failed)?;
        if let Some(files) = output {
            checked_file(files[i], text)?;
        }
        if !text.is_empty() {
            let mut parts =
                files::from_values(text.lines(), kind, size, "", true).map_err(|_| failed())?;
            prepared[key] = json!({"v4":parts["v4"].take(),"v6":parts["v6"].take()});
        }
    }
    Ok(prepared)
}

pub(in crate::router) struct Importer<'a> {
    r: Rule<'a>,
    settings: &'a Value,
    nft: Nft,
}
impl<'a> Importer<'a> {
    pub fn new(
        settings: &'a Value,
        section: &'a Value,
        table: &str,
        candidate: Option<&str>,
    ) -> Self {
        let mut nft = Nft::new(table);
        if let Some(path) = candidate {
            nft.path = path.to_owned();
        }
        Self {
            r: Rule::new(section),
            settings,
            nft,
        }
    }
    pub fn json(
        &mut self,
        file: &str,
        label: &str,
        size: usize,
        output: Option<[&str; 2]>,
    ) -> Result<()> {
        let (r, nft) = (&self.r, &mut self.nft);
        if !r.needs_sets() {
            return Ok(());
        }
        let path = cache_path(file, r, size);
        let data = if let Some(value) = path.as_deref().and_then(cached) {
            value
        } else {
            let value = extract(r, file, size, output).inspect_err(|_| {
                log(
                    "error",
                    &format!("Could not extract the subnets of {label} for nftables"),
                )
            })?;
            if let Some(path) = path {
                let _ = store(&path, &value);
            }
            value
        };
        for (key, a, b) in [
            ("unscoped", "subnets", "subnets6"),
            ("scoped", "ip_ports", "ip6_ports"),
        ] {
            if !data[key].is_null() {
                nft.families(&r.set(a), &r.set(b), &data[key])?;
            }
        }
        if data["unscoped"].is_null() && data["scoped"].is_null() {
            log(
                "warn",
                &format!("{label} has no ip_cidr entries for nftables"),
            );
        }
        Ok(())
    }

    fn subnet_sets(&self) -> (String, String) {
        let name = if self.r.ports.is_empty() {
            "subnets"
        } else {
            "port_subnets"
        };
        (self.r.set(name), self.r.set(&format!("{name}6")))
    }
    pub fn subnets<'b>(
        &mut self,
        ips: impl IntoIterator<Item = &'b str>,
        size: usize,
    ) -> Result<()> {
        if !self.r.needs_sets() {
            return Ok(());
        }
        let (v4, v6) = self.subnet_sets();
        self.nft.ips(&v4, &v6, ips, size)
    }
    pub fn plain(&mut self, path: &str, service: &str, size: usize) -> Result<()> {
        let (v4, v6) = self.subnet_sets();
        let (r, nft) = (&self.r, &mut self.nft);
        if !r.needs_sets() {
            return Ok(());
        }
        if service == "discord" {
            let file = fs::read_to_string(path)?;
            let cidrs = self.settings.items("__shared_cidrs");
            let (shared, other): (Vec<_>, Vec<_>) = file.lines().map(str::trim).partition(|line| {
                cidrs
                    .iter()
                    .any(|s| s.as_str().is_some_and(|s| s.eq_ignore_ascii_case(line)))
            });
            let first = nft.ips(
                &r.set("udp_port_subnets"),
                &r.set("udp_port_subnets6"),
                shared,
                size,
            );
            let second = nft.ips(&v4, &v6, other, size);
            first.and(second)
        } else {
            nft.families(&v4, &v6, &from_file(path, "ips", size)?)
        }
    }
}
pub(super) fn update(snapshot: &Value, mode: &str, args: &[&str]) -> Result<()> {
    let Some(s) = snapshot.items("sections").first() else {
        return Ok(());
    };
    let community = mode.starts_with("nft-add-community-");
    let json = mode.starts_with("nft-add-json-");
    let mut importer = Importer::new(
        &snapshot["settings"],
        s,
        arg(args, if json || community { 3 } else { 2 }),
        None,
    );
    if json {
        return importer.json(
            arg(args, 1),
            arg(args, 2),
            sets::size(arg(args, 8)),
            Some([arg(args, 6), arg(args, 7)]),
        );
    }
    importer.plain(
        arg(args, if community { 2 } else { 1 }),
        if community { arg(args, 1) } else { "" },
        sets::size(arg(args, if community { 9 } else { 5 })),
    )
}
