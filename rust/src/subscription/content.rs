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
    writer: BufWriter<Box<dyn Write>>,
    cache_format: Option<&'static str>,
    standalone: bool,
    refresh: Option<super::Refresh>,
}

impl Stream {
    fn new(refresh: Option<super::Refresh>) -> Self {
        Self {
            writer: BufWriter::new(Box::new(io::stdout())),
            cache_format: None,
            standalone: false,
            refresh,
        }
    }

    fn begin(&mut self, format: &'static str) -> io::Result<()> {
        if self.cache_format.is_some() {
            self.cache_format = Some(format);
            if self.standalone && format == "uri-list" {
                return self
                    .writer
                    .write_all(br#"{"version":1,"format":"uri-list","outbounds":["#);
            }
            write!(
                self.writer,
                "{{ \"version\": 1, \"format\": \"{format}\", \"outbounds\": [ "
            )
        } else {
            writeln!(self.writer, "normalize-v1 {format}")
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
                if out.cache_format.is_some() {
                    if self.added != 0 {
                        let compact = out.standalone && out.cache_format == Some("uri-list");
                        out.writer.write_all(if compact { b"," } else { b", " })?;
                    }
                    out.writer.write_all(crate::json_text(&value).as_bytes())?;
                } else {
                    serde_json::to_writer(&mut out.writer, &value).map_err(|_| Error::Io)?;
                    writeln!(out.writer)?;
                }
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
    out.begin("uri-list")?;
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
    if out.standalone {
        // The standalone file format puts both loss counters before the
        // node array. Keep the order used by older readers and signatures.
        let mut counts = Counts::default();
        let mut nodes = Vec::new();
        for entry in clash::nodes(data) {
            match entry {
                Some(Node::Valid(node)) => nodes.push(node),
                Some(Node::Placeholder) => counts.placeholders += 1,
                None => counts.skipped += 1,
            }
        }
        out.cache_format = Some("clash-yaml");
        write!(
            out.writer,
            r#"{{ "version": 1, "format": "clash-yaml", "skipped": {}, "placeholders": {}, "outbounds": [ "#,
            counts.skipped, counts.placeholders
        )?;
        for node in nodes {
            counts.record(out, Some(Node::Valid(node)))?;
        }
        return Ok(counts);
    }
    out.begin("clash-yaml")?;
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
        out.begin("sing-box-json")?;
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
    out.begin("unknown")?;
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
    let mut out = Stream::new(None);
    let counts = parse_file(mode, path, limit, &mut out)?;
    out.finish(counts, None, false)
}

fn parse_file(mode: &str, path: &OsStr, limit: u64, out: &mut Stream) -> Result<Counts, Error> {
    let mut reader = BufReader::new(File::open(path)?);
    match mode {
        "uri" => uri_list(reader, out, false),
        "clash" => {
            let mut data = String::new();
            reader.read_to_string(&mut data)?;
            clash_yaml(&data, out)
        }
        "validated" if reader.fill_buf()?.starts_with(&[0x1f, 0x8b]) => {
            let mut data = Vec::new();
            inflate(reader, limit, |chunk| data.write_all(chunk))?;
            auto(Cursor::new(data), out)
        }
        "content" | "validated" => auto(reader, out),
        _ => Err(Error::Usage),
    }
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
    let mut out = Stream::new(Some(super::Refresh::new(previous, scheduled)));
    let (counts, metadata, decoded) = parse_download(path, headers, limit, &mut out)?;
    out.finish(counts, Some(metadata), decoded)
}

fn parse_download(
    path: &OsStr,
    headers: Option<&OsStr>,
    limit: u64,
    out: &mut Stream,
) -> Result<(Counts, Value, bool), Error> {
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
    let counts = if looks_like_uri_list(&mut data.as_bytes())? {
        uri_list(data.as_bytes(), out, true)?
    } else {
        content(data, out, true)?
    };
    Ok((counts, metadata, decoded))
}

// Same decoder and history as prepare-v1. In the native controller
// stream straight into a private candidate, without serializing nodes
// into a pipe for a second parser. The caller owns publication/cleanup.
#[cfg(unix)]
pub(crate) struct Prepared {
    pub metadata: Value,
    pub decoded: bool,
    pub valid: bool,
    pub unchanged: bool,
    pub placeholders: usize,
    pub skipped: usize,
    pub added: usize,
}

#[cfg(unix)]
pub(crate) fn prepare_cache(
    path: &std::path::Path,
    headers: &std::path::Path,
    previous: Value,
    scheduled: bool,
    limit: u64,
    dest: File,
) -> Result<Prepared, Error> {
    let mut out = Stream {
        writer: BufWriter::new(Box::new(dest)),
        cache_format: Some("unknown"),
        standalone: false,
        refresh: Some(super::Refresh::new(previous, scheduled)),
    };
    let (counts, metadata, decoded) = parse_download(
        path.as_os_str(),
        headers.is_file().then_some(headers.as_os_str()),
        limit,
        &mut out,
    )?;
    let valid = counts.added > 0 && !counts.invalid;
    let unchanged = valid && out.refresh.as_ref().is_some_and(super::Refresh::unchanged);
    finish_file(out, &counts)?;
    Ok(Prepared {
        metadata,
        decoded,
        valid,
        unchanged,
        placeholders: counts.placeholders,
        skipped: counts.skipped,
        added: counts.added,
    })
}

#[cfg(unix)]
fn finish_file(mut out: Stream, counts: &Counts) -> Result<(), Error> {
    if out.standalone && out.cache_format == Some("uri-list") {
        writeln!(
            out.writer,
            "],\"skipped\":{},\"placeholders\":{}}}",
            counts.skipped, counts.placeholders
        )?;
        out.writer.flush()?;
        return Ok(());
    }
    if out.standalone && out.cache_format == Some("clash-yaml") {
        out.writer.write_all(b" ] }\n")?;
        out.writer.flush()?;
        return Ok(());
    }
    out.writer.write_all(b" ]")?;
    let always = out.cache_format != Some("sing-box-json");
    if always || counts.skipped > 0 {
        write!(out.writer, ", \"skipped\": {}", counts.skipped)?;
    }
    if always || counts.placeholders > 0 {
        write!(out.writer, ", \"placeholders\": {}", counts.placeholders)?;
    }
    out.writer.write_all(b" }\n")?;
    out.writer.flush()?;
    Ok(())
}

// Caller commits a complete adjacent file, and keeps the previous file
// intact on a decoder, validation, or filesystem error.
#[cfg(unix)]
pub(crate) fn convert_file(
    mode: &str,
    path: &OsStr,
    limit: u64,
    dest: File,
) -> Result<bool, Error> {
    if mode == "gzip" {
        let mut out = BufWriter::new(dest);
        inflate(BufReader::new(File::open(path)?), limit, |b| {
            out.write_all(b)
        })?;
        out.flush()?;
        return Ok(true);
    }
    let mut out = Stream {
        writer: BufWriter::new(Box::new(dest)),
        cache_format: Some("unknown"),
        standalone: true,
        refresh: None,
    };
    let counts = parse_file(mode, path, limit, &mut out)?;
    if counts.added == 0 {
        return Err(Error::Unsupported);
    }
    finish_file(out, &counts)?;
    Ok(mode != "validated" || !counts.invalid)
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
