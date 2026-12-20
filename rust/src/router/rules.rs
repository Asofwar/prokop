//! Rule set CLI. The generator, list importer and CLI use the same typed
//! parsers. A failed parse or short write cannot truncate an existing set.
use super::*;
use crate::{plain, ruleset};
use generator::sets;
use std::ffi::OsStr;

pub(super) fn reference(router: &Router, args: &[&str]) -> Result<u8> {
    let name = arg(args, 1);
    let value = match arg(args, 0) {
        "file-extension" => sets::extension(name),
        "is-community" => return Ok(u8::from(sets::community(name).is_none())),
        "community-kind" => match sets::community(name) {
            None => "unknown",
            Some(true) => "mixed",
            Some(false) => "domains",
        }
        .into(),
        "kind-from-reference-hint" => sets::hint(name).into(),
        "remote-format" => if sets::extension(name) == "json" {
            "source"
        } else {
            "binary"
        }
        .into(),
        "community-url" => {
            let c = router.data("list-sources", json!({}))?;
            match name {
                "github" | "supercell" | "ads_hagezi_pro" => {
                    c.s(&format!("SRS_{}_URL", name.to_ascii_uppercase()))
                }
                _ => format!("{}/{name}.srs", c.s("SRS_MAIN_URL")),
            }
        }
        _ => return Ok(1),
    };
    println!("{value}");
    Ok(0)
}

fn source(path: &str) -> Result<Value> {
    match fs::read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Value::Null),
        Err(error) => Err(error.into()),
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|_| Failure(1, "Invalid rule set JSON".into()))
        }
    }
}

fn save(path: &str, bytes: &str) -> Result<()> {
    let p = Path::new(path);
    require(
        !path.is_empty()
            && p.parent()
                .is_some_and(|d| d.as_os_str().is_empty() || d.is_dir()),
    )?;
    let mode = fs::metadata(p).map_or(0o600, |m| m.permissions().mode() & 0o777);
    replace(p, bytes.as_bytes(), mode)?;
    Ok(())
}

fn write_source(path: &str, data: &Value) -> Result<()> {
    let mut bytes = json_text(data);
    bytes.push('\n');
    save(path, &bytes)
}
fn lines(path: &str, data: &Value) -> Result<()> {
    if !path.is_empty() {
        let mut out = String::new();
        for item in values(data) {
            out.push_str(&as_string(item));
            out.push('\n');
        }
        save(path, &out)?;
    }
    Ok(())
}
fn import(args: &[&str]) -> Result<()> {
    let (plain_file, path, key) = (arg(args, 1), arg(args, 2), arg(args, 3));
    let kind = plain::Kind::parse(OsStr::new(arg(args, 4))).map_err(|_| failed())?;
    let chunk = arg(args, 5)
        .parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .unwrap_or(5000);
    let (invalid, counts) = (arg(args, 6), arg(args, 7));
    let report = !invalid.is_empty() || !counts.is_empty();
    let result = plain::import(
        kind,
        key,
        chunk,
        report,
        OsStr::new(plain_file),
        source(path)?,
    )
    .map_err(|_| failed())?;
    if result["accepted"] != 0 {
        write_source(path, &result["source"])?;
    }
    lines(invalid, &result["invalid"])?;
    lines(counts, &result["counts"])
}

pub(super) fn action(_: &Router, args: &[&str]) -> Result<u8> {
    let (mode, path, key, v) = (arg(args, 0), arg(args, 1), arg(args, 2), arg(args, 3));
    let list = |text: &str| {
        serde_json::from_str::<Value>(text)
            .ok()
            .filter(Value::is_array)
            .unwrap_or_else(|| json!([]))
    };
    match mode {
        "create-source" => write_source(path, &json!({"version":3,"rules":[]}))?,
        "tag" => println!(
            "{path}-{key}{}-ruleset",
            if v.is_empty() {
                String::new()
            } else {
                format!("-{v}")
            }
        ),
        "patch-source" => {
            let patch = match list(v) {
                Value::Array(items) => items,
                _ => Vec::new(),
            };
            write_source(path, &plain::patch(source(path)?, key, patch, usize::MAX))?;
        }
        "import-plain-list" => import(args)?,
        "extract-ip-cidr" => save(
            key,
            ruleset::extract(&read_json(path))["lines"]
                .as_str()
                .unwrap_or_default(),
        )?,
        "extract-ip-cidr-nft" => {
            let mode = if arg(args, 6) == "bypass" {
                "bypass"
            } else {
                "capture"
            };
            let root = read_json(path);
            let empty = json!({"rules":[]});
            let doc = if root["rules"].is_array() {
                &root
            } else {
                &empty
            };
            let output = ruleset::nft(doc, mode, &list(arg(args, 4)), &list(arg(args, 5)))
                .map_err(|_| failed())?;
            save(key, output["unscoped"].as_str().ok_or_else(failed)?)?;
            save(v, output["scoped"].as_str().ok_or_else(failed)?)?;
        }
        "has-domain-matchers" | "has-ip-matchers" | "has-rules" => {
            let field = match mode {
                "has-rules" => "rules",
                "has-ip-matchers" => "addresses",
                _ => "domains",
            };
            return Ok(u8::from(!ruleset::info(&read_json(path)).on(field)));
        }
        _ => return Ok(1),
    }
    Ok(0)
}
