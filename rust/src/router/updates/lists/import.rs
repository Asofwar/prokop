//! Use the same immutable UCI snapshot for every source and every nft
//! rule. A cache-only apply must never start a download under reload.lock.
use super::*;
use crate::{
    files,
    plain::{self, Kind},
};
use std::collections::HashMap;
use transfer::{format, identity, remote};
const LIMIT: usize = 5000;
type Paths<'a> = HashMap<&'a str, &'a Path>;

pub(super) fn apply_cache(router: &Router, store: &Store) -> Result<()> {
    let active = store.restore(true)?;
    let sources: Vec<_> = active
        .files()
        .iter()
        .filter(|v| v["kind"] == "source")
        .map(|v| Source {
            path: active.root.join(v.s("name")),
            url: v.s("url"),
            format: v.s("source_format"),
        })
        .collect();
    rebuild(
        &snapshot(router, "")?,
        &Remote::new(router)?,
        &sources,
        &generation::rulesets(),
        None,
    )
}

fn save(dir: &Path, name: &str, tag: &str, source: &Value) -> Result<()> {
    let file = format!("{name}-{tag}-ruleset.json");
    require(generation::managed(&file))?;
    let path = dir.join(file);
    if tag == "lists" && source.items("rules").is_empty() {
        remove_file(path);
    } else {
        let mut data = json_text(source);
        data.push('\n');
        replace(&path, data.as_bytes(), 0o644)?;
    }
    Ok(())
}
fn source<'a>(paths: &Paths<'a>, url: &str) -> Result<&'a str> {
    paths.get(url).and_then(|p| p.to_str()).ok_or_else(|| {
        log(
            "error",
            &format!(
                "List source {} is missing from the validated generation",
                identity(url, "")
            ),
        );
        failed()
    })
}
fn mixed(dir: &Path, nft: &mut nft::Importer<'_>, s: &Value, paths: &Paths<'_>) -> Result<()> {
    let files = refs(s, "domain_ip_lists");
    if files.is_empty() {
        return Ok(());
    }
    let mut data = json!({"version":3,"rules":[]});
    let dns = s["action"] == "dns";
    for reference in &files {
        let path = if remote(reference) {
            source(paths, reference)?
        } else if exists(reference) {
            reference
        } else {
            continue;
        };
        let mut domains = Vec::new();
        let mut addresses = Vec::new();
        files::mixed(path.as_ref(), |domain, raw| {
            if let Some(d) = domain {
                domains.push(Value::String(d));
            } else if !dns {
                addresses.push(Value::String(raw.to_owned()));
            }
            Ok(())
        })
        .map_err(|_| failed())?;
        if !domains.is_empty() {
            data = plain::patch(data, "domain_suffix", domains, LIMIT);
        }
        if !addresses.is_empty() {
            nft.subnets(addresses.iter().filter_map(Value::as_str), LIMIT)?;
            addresses.retain(|v| v.as_str().is_some_and(crate::ip::nft));
            if !addresses.is_empty() {
                data = plain::patch(data, "ip_cidr", addresses, LIMIT);
            }
        }
    }
    save(dir, &s.s(".name"), "lists", &data)
}
fn ruleset(nft: &mut nft::Importer<'_>, path: &str, binary: bool, label: &str) -> Result<()> {
    if !binary {
        return nft.json(path, label, LIMIT, None);
    }
    let temp = Temp::new()?;
    if !quiet("sing-box", &["rule-set", "decompile", path, "-o", &temp.0]) {
        log("error", &format!("Failed to decompile {label}"));
        return Err(failed());
    }
    nft.json(&temp.0, label, LIMIT, None)
}
fn plain_lists(
    dir: &Path,
    nft: &mut nft::Importer<'_>,
    s: &Value,
    paths: &Paths<'_>,
    domains: bool,
) -> Result<()> {
    let (key, tag, kind, matcher) = if domains {
        (
            "remote_domain_lists",
            "remote-domains",
            Kind::Domains,
            "domain_suffix",
        )
    } else {
        (
            "remote_subnet_lists",
            "remote-subnets",
            Kind::Subnets,
            "ip_cidr",
        )
    };
    let mut data = json!({"version":3,"rules":[]});
    let mut plain = false;
    let name = s.s(".name");
    for url in refs(s, key) {
        let ext = format(&url);
        let label = identity(&url, &name);
        if ext != "plain" && domains {
            continue;
        }
        let path = source(paths, &url)?;
        if ext == "plain" {
            plain = true;
            data = plain::extend(data, kind, matcher, path.as_ref()).map_err(|_| failed())?;
            if !domains {
                nft.plain(path, "", LIMIT)?;
            }
        } else {
            let label = format!("Remote {} rule set {label}", ext.to_ascii_uppercase());
            ruleset(nft, path, ext == "srs", &label)?;
        }
    }
    if plain {
        save(dir, &name, tag, &data)?;
    }
    Ok(())
}
fn custom(nft: &mut nft::Importer<'_>, s: &Value, paths: &Paths<'_>) -> Result<()> {
    for url in s["__inputs"].list("subnets") {
        let label = format!("Rule set {}", identity(&url, &s.s(".name")));
        let path = if remote(&url) {
            source(paths, &url)?
        } else if url.starts_with('/') && (url.ends_with(".srs") || url.ends_with(".json")) {
            if !exists(&url) {
                log("error", &format!("Local rule set file {url} not found"));
                return Err(failed());
            }
            &url
        } else {
            log(
                "error",
                &format!("Unsupported rule set reference for subnet import: {label}"),
            );
            return Err(failed());
        };
        ruleset(nft, path, format(&url) != "json", &label)?;
    }
    Ok(())
}
pub(super) fn rebuild(
    data: &Value,
    transfer: &Remote,
    files: &[Source],
    dir: &Path,
    candidate: Option<&str>,
) -> Result<()> {
    let table = env_or("NFT_TABLE_NAME", "ProkopTable");
    let paths = files
        .iter()
        .map(|f| (f.url.as_str(), f.path.as_path()))
        .collect();
    let mut enabled: Vec<_> = data
        .items("sections")
        .iter()
        .filter(|s| s.flag("enabled", true))
        .map(|s| {
            (
                s,
                nft::Importer::new(&data["settings"], s, &table, candidate),
            )
        })
        .collect();
    for (s, nft) in &mut enabled {
        mixed(dir, nft, s, &paths)?;
    }
    for (s, nft) in &mut enabled {
        if s["action"] == "dns" {
            continue;
        }
        for service in s["__inputs"].list("community") {
            for url in transfer.builtin(&service) {
                nft.plain(source(&paths, &url)?, &service, LIMIT)?;
            }
        }
    }
    for domains in [true, false] {
        for (s, nft) in &mut enabled {
            plain_lists(dir, nft, s, &paths, domains)?;
        }
    }
    for (s, nft) in &mut enabled {
        if s["action"] != "dns" {
            custom(nft, s, &paths)?;
        }
    }
    Ok(())
}
