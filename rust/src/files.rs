//! File inputs of nft/apply.uc. Only validated elements enter a chunk.
use super::{domain, ip, Error};
use serde_json::{json, Value};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufRead, BufReader};

fn lines(file: &OsStr, mut visit: impl FnMut(&str) -> Result<(), Error>) -> Result<(), Error> {
    let mut input = BufReader::new(File::open(file)?);
    let mut line = String::new();
    while input.read_line(&mut line)? != 0 {
        if line.contains(['\0', '\x0b', '\x0c']) {
            return Err(Error::Unsupported);
        }
        line.retain(|c| c != '\r');
        let s = line.trim_matches([' ', '\t', '\n']);
        if !s.is_empty() {
            visit(s)?;
        }
        line.clear();
    }
    Ok(())
}

pub(super) fn mixed(
    file: &OsStr,
    mut visit: impl FnMut(Option<String>, &str) -> Result<(), Error>,
) -> Result<(), Error> {
    lines(file, |s| {
        let s = s.split_once("//").map_or(s, |(before, _)| before);
        let s = s
            .split_once('#')
            .map_or(s, |(before, _)| before)
            .trim_end_matches([' ', '\t']);
        // Legacy mixed files test the domain first, even for an IPv4 literal.
        let domain = domain::suffix(s);
        if domain.is_some() || ip::list_family(s).is_some() {
            visit(domain, s)?;
        }
        Ok(())
    })
}

pub(super) fn split(file: &OsStr) -> Result<Value, Error> {
    let mut domains = String::new();
    let mut subnets = String::new();
    mixed(file, |domain, s| {
        if let Some(domain) = domain {
            domains.push_str(&domain);
            domains.push('\n');
        } else {
            subnets.push_str(s);
            subnets.push('\n');
        }
        Ok(())
    })?;
    let mut result = json!({"version":1,"kind":"split",
        "domains_bytes":domains.len(), "subnets_bytes":subnets.len()});
    result["domains"] = domains.into();
    result["subnets"] = subnets.into();
    Ok(result)
}

#[derive(Default)]
struct Chunks {
    values: Vec<String>,
    current: String,
    count: usize,
    errors: Vec<String>,
}

impl Chunks {
    fn add(&mut self, s: &str, size: usize) {
        if self.count != 0 {
            self.current.push(',');
        }
        self.current.push_str(s);
        self.count += 1;
        if self.count == size {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if self.count != 0 {
            self.values
                .push(format!("{}\t{}", self.count, self.current));
            self.current.clear();
            self.count = 0;
        }
    }

    fn invalid(&mut self, v: &str, reason: &str) {
        self.errors.push(format!("{v}\t{reason}"));
    }

    fn finish(mut self) -> Value {
        self.flush();
        let mut value = json!({});
        value["chunks"] = self.values.into();
        value["invalid"] = self.errors.into();
        value
    }

    fn with_port(&mut self, ip: Option<&str>, port: &str, size: usize) {
        if let Some(p) = normalize_port(port) {
            if let Some(ip) = ip {
                self.add(&format!("{ip} . {p}"), size);
            } else {
                self.add(&p, size);
            }
        } else {
            self.invalid(port, "is not a valid port or port range");
        }
    }
}

pub(super) fn normalize_port(s: &str) -> Option<String> {
    let number = |s: &str| {
        let s = s.trim_ascii();
        if !s.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        s.parse::<u16>().ok().filter(|n| *n > 0)
    };
    if let Some((lo, hi)) = s.split_once('-') {
        let (lo, hi) = (number(lo)?, number(hi)?);
        match lo.cmp(&hi) {
            std::cmp::Ordering::Less => Some(format!("{lo}-{hi}")),
            std::cmp::Ordering::Equal => Some(lo.to_string()),
            std::cmp::Ordering::Greater => None,
        }
    } else {
        Some(number(s)?.to_string())
    }
}

// Invalid addresses without a family are reported after IPv4 errors, once.
pub(super) fn chunks(
    file: &OsStr,
    format: &str,
    size: usize,
    ports: Option<&str>,
) -> Result<Value, Error> {
    prepare(
        format,
        size,
        ports.unwrap_or(""),
        ports.is_none(),
        |visit| lines(file, visit),
    )
}

#[cfg(unix)]
pub(super) fn from_values<'a>(
    values: impl IntoIterator<Item = &'a str>,
    format: &str,
    size: usize,
    ports: &str,
    by_family: bool,
) -> Result<Value, Error> {
    prepare(format, size, ports, by_family, |visit| {
        for line in values {
            let s = line.trim_ascii();
            if !s.is_empty() {
                visit(s)?;
            }
        }
        Ok(())
    })
}

type Visitor<'a> = dyn FnMut(&str) -> Result<(), Error> + 'a;
fn prepare(
    format: &str,
    size: usize,
    ports: &str,
    by_family: bool,
    feed: impl FnOnce(&mut Visitor<'_>) -> Result<(), Error>,
) -> Result<Value, Error> {
    let (mut v4, mut v6, mut other) = (Chunks::default(), Chunks::default(), Chunks::default());
    if !matches!(format, "ips" | "ip-ports" | "ports" | "ip-port-from-ip") {
        return Err(Error::Usage);
    }
    feed(&mut |line| {
        if format == "ports" {
            v4.with_port(None, line, size);
            return Ok(());
        }
        let ip = if format == "ip-ports" {
            let Some((ip, _)) = line.split_once(" . ") else {
                let batch = if by_family { &mut other } else { &mut v4 };
                batch.invalid(line, "is not an IP/CIDR and port nft tuple");
                return Ok(());
            };
            ip
        } else {
            line
        };
        let family = if by_family {
            ip::list_family(ip)
        } else {
            Some(4)
        };
        let batch = match family {
            Some(4) => &mut v4,
            Some(6) => &mut v6,
            _ => &mut other,
        };
        if !ip::nft(ip) {
            batch.invalid(ip, "is not IP or CIDR");
        } else if family.is_some() {
            match format {
                "ip-ports" => {
                    batch.with_port(Some(ip), line.rsplit_once(" . ").map_or("", |v| v.1), size)
                }
                "ip-port-from-ip" => {
                    for port in ports.split(',').filter(|s| !s.is_empty()) {
                        batch.with_port(Some(ip), port, size);
                    }
                }
                _ => batch.add(ip, size),
            }
        }
        Ok(())
    })?;
    let mut result =
        json!({"version":1,"kind":if by_family {"chunks"} else {"batch"},"format":format});
    if by_family {
        v4.errors.append(&mut other.errors);
        result["v4"] = v4.finish();
        result["v6"] = v6.finish();
    } else {
        result["batch"] = v4.finish();
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_chunk_order_and_duplicates() {
        let mut chunks = Chunks::default();
        for item in ["::1", "::1", "::2"] {
            chunks.add(item, 2);
        }
        assert_eq!(chunks.finish()["chunks"], json!(["2\t::1,::1", "1\t::2"]));
        for s in ["00", "+10", "65536", "0-1", "100-99", "80 . 80"] {
            assert_eq!(normalize_port(s), None);
        }
        assert_eq!(normalize_port(" 01 - 1 ").as_deref(), Some("1"));
        assert_eq!(normalize_port("003-055").as_deref(), Some("3-55"));
    }
}
