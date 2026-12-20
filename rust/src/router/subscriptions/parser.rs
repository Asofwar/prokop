//! Public subscription commands. The persistent cache update has a separate
//! commit protocol and shares the same decoder and metadata implementation.
use super::*;
use crate::{
    links,
    subscription::{self, content, metadata as meta},
};
use std::ffi::OsStr;

fn convert(mode: &str, src: &str, dest: &str) -> Result<u8> {
    require(!src.is_empty() && !dest.is_empty())?;
    if fs::symlink_metadata(dest).is_ok_and(|m| !m.is_file()) {
        return Ok(1);
    }
    let tmp = format!("{dest}.prokop.{}", stamp());
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let _cleanup = Temp(tmp.clone());
    let limit = download::limit();
    let valid = match content::convert_file(mode, OsStr::new(src), limit, file) {
        Ok(valid) => valid,
        Err(crate::Error::TooLarge) => {
            eprintln!("Subscription content unpacks to more than {limit} bytes; ignored");
            return Ok(1);
        }
        Err(_) => return Ok(1),
    };
    // Older CLI callers inspect loss information even on a validation
    // failure. Keep that diagnostic for fresh outputs only.
    if valid || !Path::new(dest).exists() {
        fs::rename(tmp, dest)?;
    }
    Ok(as_status(valid))
}

fn metadata_output(mode: &str, a: &str, b: &str, dest: &str) -> Result<u8> {
    let kind = match mode {
        "metadata-headers-json" => "headers",
        "metadata-body-json" => "body",
        "metadata-ui-json" => "ui",
        _ => "extract",
    };
    let mut paths = vec![OsString::from(a)];
    if kind == "extract" {
        paths.push(OsString::from(b));
    }
    let mut reply = meta::read(kind, &paths).map_err(|_| failed())?;
    let data = reply["value"].take();
    let present = data.as_object().is_some_and(|obj| obj.len() > 1);
    if mode == "metadata-extract-ui-file" {
        if !present {
            remove_file(dest);
            return Ok(1);
        }
        private_json(dest, &data)?;
    } else if matches!(kind, "headers" | "body") {
        println!("{data}");
    } else if present {
        println!("{}", json_text(&data));
    }
    Ok(0)
}

pub(in crate::router) fn action(_: &Router, args: &[&str]) -> Result<u8> {
    let (mode, a, b, c) = (arg(args, 0), arg(args, 1), arg(args, 2), arg(args, 3));
    match mode {
        "validate-subscription" => return Ok(as_status(valid(&read_json(a)))),
        "runtime-outbounds-equal" => {
            let signature = |path| {
                subscription::signature(read_json(path), c == "without-names").map_err(|_| failed())
            };
            return Ok(as_status(signature(a)? == signature(b)?));
        }
        "url-fragment" => print!("{}", meta::fragment(a).s("text")),
        "parse-source-entry-tsv" => {
            let reply = meta::source(a);
            let entry = &reply["entry"];
            if !entry.on("valid") {
                println!("{}", entry.s("error"));
                return Ok(1);
            }
            println!("{}\t{}", entry.s("url"), entry.s("user_agent"));
        }
        "share-link-outbound" => {
            let Some(links::Node::Valid(mut node)) = links::parse(a) else {
                return Ok(1);
            };
            node["tag"] = b.into();
            remove(&mut node, "share_link");
            remove(&mut node, "remark");
            println!("{}", json_text(&node));
        }
        "normalized-skipped-warning" => {
            let warning = meta::warning(&read_json(a))
                .map_err(|_| failed())?
                .s("message");
            if !warning.is_empty() {
                println!("{warning}");
            }
        }
        "metadata-headers-json"
        | "metadata-body-json"
        | "metadata-ui-json"
        | "metadata-extract-ui-json"
        | "metadata-extract-ui-file" => return metadata_output(mode, a, b, c),
        "normalize-uri-list" => return convert("uri", a, b),
        "normalize-clash-yaml" => return convert("clash", a, b),
        "normalize-content" => return convert("content", a, b),
        "normalize-content-validated" => return convert("validated", a, b),
        "try-decode-gzip-content" => return convert("gzip", a, a),
        _ if !mode.is_empty() && !a.is_empty() => return convert("uri", mode, a),
        _ => return Ok(2),
    }
    Ok(0)
}
