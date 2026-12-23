use super::*;
use crate::files;

pub(super) const DNS4: &str = "prokop_dns_sources";
pub(super) const DNS6: &str = "prokop_dns_sources6";
pub(super) const DNS_MAC: &str = "prokop_dns_sources_mac";
pub(super) const LIMIT: usize = 5000;

pub(super) fn size(input: &str) -> usize {
    input
        .parse::<usize>()
        .ok()
        .filter(|s| *s > 0)
        .unwrap_or(LIMIT)
}

fn lines(batch: &Value, key: &str) -> String {
    let mut data = String::new();
    for item in batch.items(key) {
        data.push_str(&text(item));
        data.push('\n');
    }
    data
}

pub(super) fn single(mode: &str, args: &[&str]) -> Result<()> {
    let prep = mode == "nft-prepare-chunks";
    let i = if prep { 1 } else { 3 };
    let data = files::chunks(
        arg(args, 0).as_ref(),
        arg(args, i),
        size(arg(args, i + 2)),
        Some(arg(args, i + 1)),
    )
    .map_err(|_| failed())?;
    let batch = &data["batch"];
    if prep {
        checked_file(arg(args, 4), lines(batch, "chunks"))?;
        checked_file(arg(args, 5), lines(batch, "invalid"))?;
        Ok(())
    } else {
        Nft::new(arg(args, 1)).chunks(arg(args, 2), batch)
    }
}

impl Nft {
    pub fn chunks(&mut self, name: &str, batch: &Value) -> Result<()> {
        let mut count = 0;
        for item in batch.items("invalid") {
            let Some((v, reason)) = item.as_str().and_then(|s| s.split_once('\t')) else {
                continue;
            };
            if v.is_empty() {
                continue;
            }
            if count < 5 {
                log("debug", &format!("'{v}' {reason}"));
            }
            count += 1;
        }
        if count > 5 {
            log(
                "debug",
                &format!("... and {} more invalid entries skipped", count - 5),
            );
        }
        for item in batch.items("chunks") {
            let (num, entries) = item
                .as_str()
                .and_then(|s| s.split_once('\t'))
                .ok_or_else(failed)?;
            if !entries.is_empty() {
                log("debug", &format!("Adding {num} elements to nft set {name}"));
                self.elements(name, entries)?;
            }
        }
        Ok(())
    }
    pub fn families(&mut self, v4: &str, v6: &str, batch: &Value) -> Result<()> {
        self.chunks(v4, &batch["v4"])?;
        self.chunks(v6, &batch["v6"])
    }
    pub fn ips<'a>(
        &mut self,
        v4: &str,
        v6: &str,
        items: impl IntoIterator<Item = &'a str>,
        size: usize,
    ) -> Result<()> {
        let data = files::from_values(items, "ips", size, "", true).map_err(|_| failed())?;
        self.families(v4, v6, &data)
    }
    pub fn sources(&mut self, r: &Rule<'_>) -> Result<()> {
        for (key, iplist) in [("sources", &r.sources), ("excluded_sources", &r.exclude)] {
            if !iplist.is_empty() {
                self.ips(
                    &r.set(key),
                    &r.set(&format!("{key}6")),
                    iplist.split(','),
                    LIMIT,
                )?;
            }
        }
        for (field, suffix) in [(SOURCE, "sources_mac"), (EXCLUDED, "excluded_sources_mac")] {
            if r.has_mac(field) {
                self.elements(&r.set(suffix), &r.macs(field).join(", "))?;
            }
        }
        Ok(())
    }
    pub fn populate(&mut self, sections: &[Value], pending: &str) -> Result<()> {
        let mut deferred: HashSet<_> = pending
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect();
        for section in sections.iter().filter(|s| keep(s)) {
            deferred.remove(&section.s(".name"));
        }
        let (ips, macs) = dns_sources(sections, &deferred);
        if !macs.is_empty() {
            self.elements(DNS_MAC, &macs.join(", "))?;
        }
        self.ips(DNS4, DNS6, ips.iter().map(String::as_str), LIMIT)?;
        for section in sections {
            if !section.flag("enabled", true) || section["action"] == "dns" {
                continue;
            }
            let r = Rule::new(section);
            if !r.needs_sets() {
                continue;
            }
            self.sources(&r)?;
            if deferred.contains(&r.named()) {
                continue;
            }
            if r.has_mac(FULL) {
                self.elements(&r.set("fully_sources_mac"), &r.macs(FULL).join(", "))?;
            }
            let mut seen = HashSet::new();
            let values = &r.data["devices"][FULL];
            self.ips(
                &r.set("fully_sources"),
                &r.set("fully_sources6"),
                values
                    .items("ips")
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|s| seen.insert(*s)),
                LIMIT,
            )?;
            let subnets = if r.ports.is_empty() {
                "subnets"
            } else {
                "port_subnets"
            };
            self.ips(
                &r.set(subnets),
                &r.set(&format!("{subnets}6")),
                r.targets.split(','),
                LIMIT,
            )?;
            if r.port_only() {
                self.elements(&r.set("ports"), &r.ports)?;
            }
        }
        Ok(())
    }
}
