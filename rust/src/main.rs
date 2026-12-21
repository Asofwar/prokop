//! OpenWrt operations and the portable list/subscription processors.
#![forbid(unsafe_code)]

mod domain;
mod files;
mod ip;
mod links;
mod plain;
mod ports;
#[cfg(unix)]
mod router;
mod ruleset;
mod subscription;

use serde_json::Value;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::process::ExitCode;

#[derive(Debug)]
enum Error {
    Usage,
    Unsupported,
    TooLarge,
    InvalidGzip,
    Io,
}

impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Io
    }
}

// json-c on the router has a lower depth limit and truncates keys at NUL.
fn compatible_json(value: &Value, depth: u8) -> bool {
    depth < 32
        && match value {
            Value::Object(obj) => obj
                .iter()
                .all(|(key, v)| !key.contains('\0') && compatible_json(v, depth + 1)),
            Value::Array(arr) => arr.iter().all(|v| compatible_json(v, depth + 1)),
            _ => true,
        }
}

fn read_json(path: &OsString) -> Result<Value, Error> {
    let file = File::open(path)?;
    let value = serde_json::from_reader(BufReader::new(file)).map_err(|_| Error::Unsupported)?;
    if !compatible_json(&value, 0) {
        return Err(Error::Unsupported);
    }
    Ok(value)
}

fn reply(value: &Value) -> Result<(), Error> {
    let mut out = BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut out, value).map_err(|_| Error::Io)?;
    writeln!(out)?;
    out.flush()?;
    Ok(())
}

fn chunk_size(size: &OsString) -> Result<usize, Error> {
    size.to_str()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .ok_or(Error::Usage)
}

// The caller writes exactly this many bytes through an anonymous pipe. Read
// before writing any result, even if the input exceeds the pipe capacity.
fn private_input(size: &OsString) -> Result<String, Error> {
    let size = size
        .to_str()
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or(Error::Usage)?;
    let mut input = String::new();
    let mut out = io::stdout().lock();
    writeln!(out, "ready")?;
    out.flush()?;
    if io::stdin().lock().take(size).read_to_string(&mut input)? as u64 != size {
        return Err(Error::Io);
    }
    Ok(input)
}

// The wire format uses doubles with 14 significant digits. Integer-valued
// doubles keep ".0" so 1 and 1.0 remain distinct in a runtime signature.
fn double_text(value: f64) -> String {
    let scientific = format!("{value:.13e}");
    let (digits, power) = scientific.split_once('e').unwrap();
    let power = power.parse::<i32>().unwrap();
    if !(-4..14).contains(&power) {
        let digits = digits.trim_end_matches('0').trim_end_matches('.');
        return format!("{digits}e{power:+03}");
    }
    let decimals = (13 - power) as usize;
    let mut result = format!("{value:.decimals$}");
    if decimals == 0 {
        result.push_str(".0");
    } else {
        result.truncate(result.trim_end_matches('0').len());
        if result.ends_with('.') {
            result.push('0');
        }
    }
    result
}

// The public JSON format puts spaces inside arrays and objects. Their exact
// spelling matters for generic patch-source sorting and diagnostic lines.
fn write_json_text(out: &mut impl Write, v: &Value) -> io::Result<()> {
    match v {
        Value::Number(n) if n.is_f64() => {
            out.write_all(double_text(n.as_f64().unwrap()).as_bytes())?
        }
        Value::Array(items) => {
            out.write_all(b"[")?;
            for (i, item) in items.iter().enumerate() {
                out.write_all(if i == 0 { b" " } else { b", " })?;
                write_json_text(out, item)?;
            }
            out.write_all(b" ]")?;
        }
        Value::Object(fields) => {
            out.write_all(b"{")?;
            for (i, (key, item)) in fields.iter().enumerate() {
                out.write_all(if i == 0 { b" " } else { b", " })?;
                serde_json::to_writer(&mut *out, key)?;
                out.write_all(b": ")?;
                write_json_text(out, item)?;
            }
            out.write_all(b" }")?;
        }
        _ => serde_json::to_writer(out, v)?,
    }
    Ok(())
}

fn json_text(v: &Value) -> String {
    let mut bytes = Vec::new();
    write_json_text(&mut bytes, v).expect("writing a JSON value to memory");
    String::from_utf8(bytes).expect("JSON is UTF-8")
}

fn as_string(v: &Value) -> std::borrow::Cow<'_, str> {
    match v {
        Value::String(s) => s.as_str().into(),
        Value::Null => "".into(),
        _ => json_text(v).into(),
    }
}

fn source(paths: &[OsString]) -> Result<Value, Error> {
    match paths {
        [] => Ok(Value::Null),
        [file] => read_json(file),
        _ => Err(Error::Usage),
    }
}

fn private_json(size: &OsString) -> Result<Value, Error> {
    let v = serde_json::from_str(&private_input(size)?).map_err(|_| Error::Unsupported)?;
    if !compatible_json(&v, 0) {
        return Err(Error::Unsupported);
    }
    Ok(v)
}

fn run(args: &[OsString]) -> Result<(), Error> {
    match args {
        [cmd, size] if cmd == "serialize-v1" => {
            reply(&serde_json::json!({"version":1,"kind":"serialize",
            "link":links::share::serialize(&private_json(size)?).unwrap_or_default()}))
        }
        [cmd, mode, path] if cmd == "share-v1" => match mode.to_str() {
            Some("file") => reply(&links::share::populate(read_json(path)?)?),
            Some("data") => reply(&links::share::links(&private_json(path)?)?),
            _ => Err(Error::Usage),
        },
        [cmd, mode, files @ ..] if cmd == "metadata-v1" => reply(&subscription::metadata::read(
            mode.to_str().ok_or(Error::Usage)?,
            files,
        )?),
        [cmd, file] if cmd == "warning-v1" => {
            reply(&subscription::metadata::warning(&read_json(file)?)?)
        }
        [cmd, size] if cmd == "source-v1" => {
            reply(&subscription::metadata::source(&private_input(size)?))
        }
        [cmd, size] if cmd == "fragment-v1" => {
            reply(&subscription::metadata::fragment(&private_input(size)?))
        }
        [cmd, next, previous @ ..] if cmd == "aliases-v1" => {
            reply(&subscription::aliases(source(previous)?, read_json(next)?)?)
        }
        [cmd, size] if cmd == "link-v1" => reply(&links::single(&private_input(size)?)),
        [cmd, mode, limit, kind, file, rest @ ..] if cmd == "prepare-v1" => {
            let scheduled = match mode.to_str() {
                Some("named") => false,
                Some("without-names") => true,
                _ => return Err(Error::Usage),
            };
            let (headers, previous) = match (kind.to_str(), rest) {
                (Some("headers"), [header, previous @ ..]) => (Some(header.as_os_str()), previous),
                (Some("no-headers"), previous) => (None, previous),
                _ => return Err(Error::Usage),
            };
            subscription::content::prepare(
                file,
                headers,
                source(previous)?,
                scheduled,
                chunk_size(limit)? as u64,
            )
        }
        [cmd, mode, limit, file] if cmd == "normalize-v1" => subscription::content::normalize(
            mode.to_str().ok_or(Error::Usage)?,
            file,
            chunk_size(limit)? as u64,
        ),
        [cmd, limit, file] if cmd == "gunzip-v1" => {
            subscription::content::gunzip(file, chunk_size(limit)? as u64)
        }
        [cmd, kind, size, file] if cmd == "plain-v1" => reply(&plain::values(
            plain::Kind::parse(kind)?,
            chunk_size(size)?,
            file,
        )?),
        [cmd, kind, key, size, mode, file, existing @ ..] if cmd == "import-v1" => {
            let report = match mode.to_str() {
                Some("report") => true,
                Some("quiet") => false,
                _ => return Err(Error::Usage),
            };
            reply(&plain::import(
                plain::Kind::parse(kind)?,
                key.to_str().ok_or(Error::Usage)?,
                chunk_size(size)?,
                report,
                file,
                source(existing)?,
            )?)
        }
        [cmd, key, existing @ .., size] if cmd == "patch-v1" => {
            let values =
                serde_json::from_str(&private_input(size)?).map_err(|_| Error::Unsupported)?;
            let key = key.to_str().ok_or(Error::Usage)?;
            let mut out = serde_json::json!({"version":1,"kind":"patch","key":key});
            out["source"] = plain::patch(source(existing)?, key, values, usize::MAX);
            reply(&out)
        }
        [cmd, file] if cmd == "extract-v1" => reply(&ruleset::extract(&read_json(file)?)),
        [cmd, file] if cmd == "split-v1" => reply(&files::split(file)?),
        [cmd, format, size, file] if cmd == "chunks-v1" => reply(&files::chunks(
            file,
            format.to_str().ok_or(Error::Usage)?,
            chunk_size(size)?,
            None,
        )?),
        [cmd, format, ports, size, file] if cmd == "batch-v1" => reply(&files::chunks(
            file,
            format.to_str().ok_or(Error::Usage)?,
            chunk_size(size)?,
            Some(ports.to_str().ok_or(Error::Usage)?),
        )?),
        [cmd, file] if cmd == "info-v1" => reply(&ruleset::info(&read_json(file)?)),
        [cmd, mode, ports, ranges, file] if cmd == "nft-v1" => {
            let mode = mode.to_str().ok_or(Error::Usage)?;
            if !matches!(mode, "capture" | "bypass") {
                return Err(Error::Usage);
            }
            let parse = |arg: &OsString| {
                serde_json::from_str(arg.to_str().ok_or(Error::Usage)?)
                    .map_err(|_| Error::Unsupported)
            };
            reply(&ruleset::nft(
                &read_json(file)?,
                mode,
                &parse(ports)?,
                &parse(ranges)?,
            )?)
        }
        [cmd, mode, left, right] if cmd == "compare-v1" => {
            let ignore_names = match mode.to_str() {
                Some("named") => false,
                Some("without-names") => true,
                _ => return Err(Error::Usage),
            };
            let equal = subscription::signature(read_json(left)?, ignore_names)?
                == subscription::signature(read_json(right)?, ignore_names)?;
            reply(&serde_json::json!({"version":1, "kind":"compare", "equal":equal}))
        }
        [cmd, file] if cmd == "validate-v1" => {
            let valid = subscription::valid(&read_json(file)?);
            reply(&serde_json::json!({"version":1, "kind":"validate", "valid":valid}))
        }
        _ => Err(Error::Usage),
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args[0] == "--version" {
        println!("prokop-core {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    #[cfg(unix)]
    if args.first().is_some_and(|a| a == "install") {
        return router::install(&args[1..]);
    }
    #[cfg(unix)]
    if args.first().is_some_and(|a| a == "cli") {
        return router::cli::run(&args[1..]);
    }
    #[cfg(unix)]
    if args.first().is_some_and(|a| a == "router-v1") {
        return router::dispatch(&args[1..]);
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::Usage) => ExitCode::from(2),
        Err(Error::Unsupported) => ExitCode::from(3),
        Err(Error::TooLarge) => ExitCode::from(4),
        Err(Error::InvalidGzip) => ExitCode::from(5),
        Err(Error::Io) => ExitCode::FAILURE,
    }
}

#[cfg(test)]
mod json_tests {
    use super::*;

    #[test]
    fn writes_protocol_json_to_a_bounded_sink() {
        let value = serde_json::json!({"quote\"": [[], {}, null, true, 1, -0.0, 1.2345678901234567, "a\n\\б"]});
        let expected =
            r#"{ "quote\"": [ [ ], { }, null, true, 1, -0.0, 1.2345678901235, "a\n\\б" ] }"#;
        let mut buf = vec![0; expected.len()];
        write_json_text(&mut buf.as_mut_slice(), &value).unwrap();
        assert_eq!(buf, expected.as_bytes());
        assert_eq!(json_text(&value), expected);
        let err = write_json_text(&mut &mut buf[..3], &value).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WriteZero);
    }
}
