//! Read-only worker. The ucode caller owns the rule set and all writes.
#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::process::ExitCode;

#[derive(Clone, Copy)]
enum Kind {
    Domains,
    Subnets,
}

#[derive(Debug)]
enum Error {
    Unsupported,
    Io,
}

impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Io
    }
}

fn domain(s: &str) -> Result<bool, Error> {
    let name = s.strip_prefix('.').unwrap_or(s);
    if name.len() > 253 {
        return Ok(false);
    }
    for label in name.split('.') {
        // The legacy encoder retries a leading hyphen through punycode.
        if label.starts_with('-') {
            return Err(Error::Unsupported);
        }
        if label.is_empty()
            || label.len() > 63
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn subnet(s: &str) -> Result<bool, Error> {
    let (addr, prefix) = match s.split_once('/') {
        Some((a, p)) => (a, Some(p)),
        None => (s, None),
    };
    let v6 = addr.contains(':');
    if v6 && addr.contains('.') {
        // Embedded IPv4 has different legacy decimal and placement rules.
        return Err(Error::Unsupported);
    }
    if let Some(p) = prefix {
        if p.len() > 1 && p.starts_with('0') {
            return if v6 {
                Err(Error::Unsupported)
            } else {
                Ok(false)
            };
        }
        if !p.bytes().all(|b| b.is_ascii_digit())
            || !matches!(p.parse::<u8>(), Ok(n) if n <= if v6 {128} else {32})
        {
            return Ok(false);
        }
    }
    if v6 {
        return Ok(addr.parse::<Ipv6Addr>().is_ok());
    }
    let addr = if prefix.is_none() {
        addr.strip_suffix('.').unwrap_or(addr)
    } else {
        addr
    };
    Ok(addr.parse::<Ipv4Addr>().is_ok())
}

fn normalize(mut input: impl BufRead, kind: Kind, chunk: usize) -> Result<Vec<String>, Error> {
    let mut values = Vec::new();
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        if !line.is_ascii() || line.contains(['\0', '\x0b', '\x0c']) {
            return Err(Error::Unsupported);
        }
        let s = line.trim_matches([' ', '\t', '\n', '\r']);
        match kind {
            Kind::Domains if domain(s)? => values.push(s.to_ascii_lowercase()),
            Kind::Subnets if subnet(s)? => values.push(s.to_owned()),
            _ => {}
        }
    }
    // The first insertion preserves input order. Any subsequent insertion
    // in 2.x sorts and deduplicates the union of all chunks.
    if values.len() > chunk {
        values.sort_unstable();
        values.dedup();
    }
    Ok(values)
}

fn run(kind: Kind, chunk: usize, file: &std::ffi::OsStr) -> Result<(), Error> {
    let values = normalize(BufReader::new(File::open(file)?), kind, chunk)?;
    let mut out = BufWriter::new(io::stdout().lock());
    let key = match kind {
        Kind::Domains => "domains",
        Kind::Subnets => "subnets",
    };
    write!(
        out,
        "{{\"version\":1,\"kind\":\"{key}\",\"count\":{},\"values\":[",
        values.len()
    )?;
    // Only validated ASCII labels and IP literals reach this writer.
    for (i, value) in values.iter().enumerate() {
        if i != 0 {
            out.write_all(b",")?;
        }
        write!(out, "\"{value}\"")?;
    }
    writeln!(out, "]}}")?;
    out.flush()?;
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().collect();
    if args.len() != 5 || args[1] != "plain-v1" {
        eprintln!("usage: prokop-core plain-v1 <domains|subnets> <chunk-size> <file>");
        return ExitCode::from(2);
    }
    let kind = match args[2].to_str() {
        Some("domains") => Kind::Domains,
        Some("subnets") => Kind::Subnets,
        _ => return ExitCode::from(2),
    };
    let Some(chunk) = args[3]
        .to_str()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|n| *n > 0)
    else {
        return ExitCode::from(2);
    };
    match run(kind, chunk, &args[4]) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::Unsupported) => ExitCode::from(3),
        Err(Error::Io) => ExitCode::FAILURE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary_counts_valid_entries_before_deduplication() {
        let input = b".Z.test\r\n*.bad\nz.test\n.Z.TEST\n";
        assert_eq!(
            normalize(&input[..], Kind::Domains, 3).unwrap(),
            [".z.test", "z.test", ".z.test"]
        );
        assert_eq!(
            normalize(&input[..], Kind::Domains, 2).unwrap(),
            [".z.test", "z.test"]
        );
    }

    #[test]
    fn ascii_labels() {
        assert!(domain(&"a".repeat(63)).unwrap());
        assert!(!domain(&"a".repeat(64)).unwrap());
        for s in [".", "a..b", "ab-", "a.test.", "a\"b", "x\\y"] {
            assert!(!domain(s).unwrap());
        }
        assert!(matches!(domain("-test"), Err(Error::Unsupported)));
        assert!(matches!(
            normalize("example.org\nпример.рф".as_bytes(), Kind::Domains, 1),
            Err(Error::Unsupported)
        ));
    }

    #[test]
    fn preserve_address_spelling() {
        let input =
            b"10.0.0.1.\n10.0.0.1/32\n10.0.0.1/33\n001.0.0.1\n2001:DB8::F/128\n::/129\n::/0\n";
        assert_eq!(
            normalize(&input[..], Kind::Subnets, 5).unwrap(),
            ["10.0.0.1.", "10.0.0.1/32", "2001:DB8::F/128", "::/0"]
        );
    }
}
