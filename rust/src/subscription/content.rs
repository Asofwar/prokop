//! One invocation owns format detection, decoding, conversion, loss counts
//! and validation. The consumer commits only after the trailer and EOF.
use super::{clash, singbox, valid_node, yaml};
use crate::{
    links::{self, Node, WS},
    Error,
};
use flate2::read::MultiGzDecoder;
use serde_json::Value;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Cursor, Read, Seek, Write};

struct Stream {
    writer: BufWriter<io::Stdout>,
    refresh: Option<super::Refresh>,
}

impl Stream {
    fn new(refresh: Option<super::Refresh>) -> Self {
        Self {
            writer: BufWriter::new(io::stdout()),
            refresh,
        }
    }

    fn finish(
        mut self,
        counts: Counts,
        metadata: Option<Value>,
        decoded: bool,
    ) -> Result<(), Error> {
        let valid = counts.added > 0 && !counts.invalid;
        writeln!(
            self.writer,
            "done {} {} {} {}",
            counts.added,
            counts.skipped,
            counts.placeholders,
            u8::from(valid)
        )?;
        if let Some(refresh) = self.refresh {
            let summary = serde_json::json!({"version":1,"kind":"prepare","metadata":metadata,"decoded":decoded,
                 "unchanged":valid && refresh.unchanged()});
            serde_json::to_writer(&mut self.writer, &summary).map_err(|_| Error::Io)?;
            writeln!(self.writer)?;
        }
        self.writer.flush()?;
        Ok(())
    }
}

#[derive(Default)]
struct Counts {
    added: usize,
    skipped: usize,
    placeholders: usize,
    invalid: bool,
}

impl Counts {
    fn record(&mut self, out: &mut Stream, entry: Option<Node>) -> Result<(), Error> {
        match entry {
            Some(Node::Valid(mut value)) => {
                if let Some(refresh) = out.refresh.as_mut() {
                    refresh.prepare(&mut value);
                }
                self.invalid |= !valid_node(&value);
                serde_json::to_writer(&mut out.writer, &value).map_err(|_| Error::Io)?;
                writeln!(out.writer)?;
                self.added += 1;
            }
            Some(Node::Placeholder) => self.placeholders += 1,
            None => self.skipped += 1,
        }
        Ok(())
    }
}

fn uri_list(
    mut reader: impl BufRead,
    out: &mut Stream,
    strip_metadata: bool,
) -> Result<Counts, Error> {
    writeln!(out.writer, "normalize-v1 uri-list")?;
    let mut counts = Counts::default();
    let mut line = String::new();
    let mut lines = 0;
    while reader.read_line(&mut line)? != 0 {
        lines += 1;
        let s = line.trim_matches(WS);
        if !s.is_empty()
            && !s.starts_with('#')
            && !(strip_metadata && lines <= 20 && super::metadata::preamble(s))
        {
            counts.record(out, links::parse(s))?;
        }
        line.clear();
    }
    Ok(counts)
}

fn looks_like_uri_list(input: &mut impl BufRead) -> io::Result<bool> {
    for line in input.lines().take(200) {
        let line = line?;
        let s = line.trim_matches(WS);
        if s.is_empty() || s.starts_with('#') || super::metadata::preamble(s) {
            continue;
        }
        if matches!(
            s.split_once("://").map(|(kind, _)| kind),
            Some(
                "ss" | "tuic"
                    | "anytls"
                    | "vmess"
                    | "vless"
                    | "trojan"
                    | "hysteria2"
                    | "hy2"
                    | "socks"
                    | "socks4"
                    | "socks4a"
                    | "socks5"
                    | "socks5h"
            )
        ) {
            return Ok(true);
        }
        if s.starts_with(['{', '[']) || s.contains("proxies:") {
            break;
        }
    }
    Ok(false)
}

fn clash_yaml(data: &str, out: &mut Stream) -> Result<Counts, Error> {
    writeln!(out.writer, "normalize-v1 clash-yaml")?;
    let mut counts = Counts::default();
    for entry in clash::nodes(data) {
        counts.record(out, entry)?;
    }
    Ok(counts)
}

fn content(mut data: String, out: &mut Stream, base64: bool) -> Result<Counts, Error> {
    data.retain(|c| c != '\r');
    if data
        .lines()
        .take(20)
        .any(|s| super::metadata::preamble(s.trim_matches(WS)))
    {
        data = data
            .split('\n')
            .enumerate()
            .filter_map(|(i, s)| {
                (i >= 20 || !super::metadata::preamble(s.trim_matches(WS))).then_some(s)
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    if data.trim_start_matches(WS).starts_with(['{', '[']) {
        // json-c accepts some non-standard syntax. Hand the entire body
        // back to the compatibility parser when serde cannot represent it.
        let value: Value = serde_json::from_str(&data).map_err(|_| Error::Unsupported)?;
        if !crate::compatible_json(&value, 0) {
            return Err(Error::Unsupported);
        }
        drop(data);
        let feed = singbox::convert(value);
        writeln!(out.writer, "normalize-v1 sing-box-json")?;
        let mut counts = Counts {
            skipped: feed.skipped,
            placeholders: feed.placeholders,
            ..Counts::default()
        };
        for node in feed.nodes {
            counts.record(out, Some(Node::Valid(node)))?;
        }
        return Ok(counts);
    }
    if data.contains("proxies:") && data.lines().any(yaml::header) {
        return clash_yaml(&data, out);
    }
    if data.contains("://") {
        return uri_list(data.as_bytes(), out, false);
    }
    if base64 {
        if let Some(bytes) = links::b64(&data) {
            if let Ok(decoded) = String::from_utf8(bytes) {
                drop(data);
                return content(decoded, out, false);
            }
        }
    }
    writeln!(out.writer, "normalize-v1 unknown")?;
    Ok(Counts::default())
}

fn auto(mut input: impl BufRead + Seek, out: &mut Stream) -> Result<Counts, Error> {
    let uri = looks_like_uri_list(&mut input)?;
    input.rewind()?;
    if uri {
        return uri_list(input, out, true);
    }
    let mut data = String::new();
    input.read_to_string(&mut data)?;
    content(data, out, true)
}

fn inflate(
    input: impl Read,
    limit: u64,
    mut emit: impl FnMut(&[u8]) -> io::Result<()>,
) -> Result<u64, Error> {
    let mut gz = MultiGzDecoder::new(input).take(limit.saturating_add(1));
    let mut bytes = 0u64;
    let mut buffer = [0u8; 32768];
    loop {
        let n = gz.read(&mut buffer).map_err(|_| Error::InvalidGzip)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        if bytes > limit {
            return Err(Error::TooLarge);
        }
        emit(&buffer[..n])?;
    }
    if bytes == 0 {
        return Err(Error::InvalidGzip);
    }
    Ok(bytes)
}

pub(crate) fn gunzip(path: &OsStr, limit: u64) -> Result<(), Error> {
    let mut input = BufReader::new(File::open(path)?);
    if !input.fill_buf()?.starts_with(&[0x1f, 0x8b]) {
        return Err(Error::InvalidGzip);
    }
    let mut out = BufWriter::new(io::stdout().lock());
    writeln!(out, "gzip-v1")?;
    let bytes = inflate(input, limit, |chunk| {
        writeln!(out, "{}", chunk.len())?;
        out.write_all(chunk)
    })?;
    writeln!(out, "done {bytes}")?;
    out.flush()?;
    Ok(())
}

pub(crate) fn normalize(mode: &str, path: &OsStr, limit: u64) -> Result<(), Error> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut out = Stream::new(None);
    let counts = match mode {
        "uri" => uri_list(reader, &mut out, false)?,
        "clash" => {
            let mut data = String::new();
            reader.read_to_string(&mut data)?;
            clash_yaml(&data, &mut out)?
        }
        "validated" if reader.fill_buf()?.starts_with(&[0x1f, 0x8b]) => {
            let mut data = Vec::new();
            inflate(reader, limit, |chunk| data.write_all(chunk))?;
            auto(Cursor::new(data), &mut out)?
        }
        "content" | "validated" => auto(reader, &mut out)?,
        _ => return Err(Error::Usage),
    };
    out.finish(counts, None, false)
}

// The cache transaction never publishes files here. A single decision
// based on the whole response goes back to the owner of the UCI lock.
pub(crate) fn prepare(
    path: &OsStr,
    headers: Option<&OsStr>,
    previous: Value,
    scheduled: bool,
    limit: u64,
) -> Result<(), Error> {
    let mut reader = BufReader::new(File::open(path)?);
    let decoded = reader.fill_buf()?.starts_with(&[0x1f, 0x8b]);
    let mut raw = Vec::new();
    if decoded {
        inflate(reader, limit, |chunk| raw.write_all(chunk))?;
    } else {
        reader.read_to_end(&mut raw)?;
    }
    let data = String::from_utf8(raw).map_err(|_| Error::Unsupported)?;
    let headers = headers
        .map(std::fs::read_to_string)
        .transpose()?
        .unwrap_or_default();
    let metadata = super::metadata::extract(&headers, &data)?;
    let mut out = Stream::new(Some(super::Refresh::new(previous, scheduled)));
    let counts = if looks_like_uri_list(&mut data.as_bytes())? {
        uri_list(data.as_bytes(), &mut out, true)?
    } else {
        content(data, &mut out, true)?
    };
    out.finish(counts, Some(metadata), decoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    fn compressed(data: &[u8]) -> Vec<u8> {
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(data).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn gzip_cap_applies_across_members_and_crc_is_checked() {
        let mut gz = compressed(b"one");
        gz.extend(compressed(b"two"));
        let mut output = Vec::new();
        inflate(&gz[..], 6, |chunk| output.write_all(chunk)).unwrap();
        assert_eq!(output, b"onetwo");
        assert!(matches!(
            inflate(&gz[..], 5, |_| Ok(())),
            Err(Error::TooLarge)
        ));
        gz.pop();
        assert!(matches!(
            inflate(&gz[..], 6, |_| Ok(())),
            Err(Error::InvalidGzip)
        ));
    }
}
