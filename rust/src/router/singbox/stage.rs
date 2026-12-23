//! Private staging, publication and rollback. The dashboard sees a single
//! section-cache generation, including removal of sections no longer in UCI.
use super::*;
use std::os::unix::fs::DirBuilderExt;

pub(super) fn section_dir() -> String {
    env_or(
        "PROKOP_SECTION_CACHE_DIR",
        &state_dir().join("section-cache").to_string_lossy(),
    )
}
pub(super) fn cache(path: &str) -> String {
    format!("{path}.section-cache")
}
fn sibling(kind: &str) -> String {
    format!("{}.{kind}.{}", section_dir(), std::process::id())
}

pub(super) fn discard(path: &str, backup: bool) -> bool {
    if path.is_empty() {
        return true;
    }
    remove_file(path);
    if !backup {
        remove_file(format!("{path}.fingerprint"));
    }
    remove_tree(cache(path))
}

fn publish(router: &Router, source: &str, path: &str) -> Result<()> {
    require(!path.is_empty() && !source.is_empty() && source != path)?;
    let bytes = fs::read(source).map_err(|_| {
        log(
            "error",
            &format!("Cannot read {source} to publish it as {path}; {path} was left unchanged"),
        );
        failed()
    })?;
    ensure_parent(Path::new(path)).map_err(|_|{
        log("error",&format!("Cannot create the directory of {path}; the sing-box configuration was not published"));failed()
    })?;
    if fs::read(path).as_deref().ok() != Some(&bytes) {
        let suffix = format!(".prokop-new.{}", std::process::id());
        if named_replace(path, &suffix, &bytes, 0o600, false).is_err() {
            if let Some(link) = fs::read_link(path).ok().filter(|_| !exists(path)) {
                log("error",&format!("{path} is a symlink that points to nothing ({}); it was left as it is and the sing-box configuration was not published",link.display()));
            } else {
                log("error",&format!("Cannot write, read back or rename {path}{suffix} (is the overlay full?); {path} was left unchanged"));
            }
            return Err(failed());
        }
    }
    remove_file(source);
    user::published(router, path, false);
    Ok(())
}

pub(super) fn save(router: &Router, source: &str, path: &str) -> Result<()> {
    require(!source.is_empty() && source != path && !path.is_empty())?;
    if fs::metadata(path).is_ok_and(|m| m.is_file()) {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    if hash_file(source).is_none_or(|hash| hash_file(path) != Some(hash)) {
        log(
            "info",
            &format!("sing-box configuration changed; updating {path}"),
        );
        return publish(router, source, path);
    }
    log("info", "sing-box configuration is unchanged");
    remove_file(source);
    user::published(router, path, false);
    Ok(())
}

fn private_dir(path: &str) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

fn build(source: &str, candidate: &str) -> Result<()> {
    let live = section_dir();
    for suffix in [".old.", ".new."] {
        reap_files(Path::new(&live), suffix, true);
    }
    require(remove_tree(candidate))?;
    ensure_parent(Path::new(&live))?;
    private_dir(candidate)?;
    if !exists(source) {
        return Ok(());
    }
    for file in fs::read_dir(source)? {
        let entry = file?;
        let name = entry.file_name();
        let Some(stem) = name.to_str().and_then(|v| v.strip_suffix(".json")) else {
            continue;
        };
        if stem.is_empty()
            || !stem
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            continue;
        }
        require(!failure("section-cache-build") && entry.file_type()?.is_file())?;
        let bytes = fs::read(entry.path())?;
        replace(&Path::new(candidate).join(name), &bytes, 0o600)?;
    }
    Ok(())
}

fn swap(candidate: &str, keep: Option<&str>) -> Result<()> {
    let live = section_dir();
    let previous = sibling("old");
    let present = exists(&live);
    if let Some(backup) = keep {
        require(remove_tree(backup))?;
        let saved = if present {
            run("cp", &["-a", &live, backup])
        } else {
            private_dir(backup).is_ok()
        };
        if !saved {
            log("error","Cannot keep the previous sing-box section caches for a rollback; they were left as they are");
            return Err(failed());
        }
    }
    require(remove_tree(&previous))?;
    if present {
        fs::rename(&live, &previous)?;
    }
    if failure("section-cache-swap") || fs::rename(candidate, &live).is_err() {
        if present && fs::rename(&previous, &live).is_err() {
            log("fatal",&format!("Cannot put the previous sing-box section caches back in place; they are kept at {previous}"));
        }
        return Err(failed());
    }
    remove_tree(&previous);
    Ok(())
}

pub(super) fn publish_cache(path: &str, backup: &str) -> Result<()> {
    require(!path.is_empty())?;
    let source = cache(path);
    let keep = (!backup.is_empty()).then(|| cache(backup));
    if let Some(dir) = &keep {
        require(remove_tree(dir))?;
    }
    let candidate = sibling("new");
    if let Err(err) = build(&source, &candidate).and_then(|_| swap(&candidate, keep.as_deref())) {
        remove_tree(&candidate);
        if let Some(dir) = keep {
            remove_tree(dir);
        }
        return Err(err);
    }
    remove_tree(source);
    Ok(())
}

pub(super) fn restore(router: &Router, backup: &str, dns: bool) -> Result<()> {
    let path = router.settings()?.s("config_path");
    require(!path.is_empty() && !backup.is_empty() && exists(backup))?;
    publish(router, backup, &path)?;
    let kept = cache(backup);
    if dns || !exists(&kept) {
        return Ok(());
    }
    let candidate = sibling("new");
    require(remove_tree(&candidate))?;
    let moved = fs::rename(&kept, &candidate).is_ok() || run("mv", &["-f", &kept, &candidate]);
    if !moved || swap(&candidate, None).is_err() {
        log("error","Cannot restore the previous sing-box section caches; the dashboard and the Priority worker may show the rejected generation until the next reload");
        if moved {
            let _ = fs::rename(candidate, kept);
        }
        return Err(failed());
    }
    Ok(())
}
pub(super) fn commit(router: &Router, path: &str, backup: &str) -> Result<()> {
    let config = router.settings()?.s("config_path");
    require(
        !config.is_empty()
            && exists(path)
            && !backup.is_empty()
            && backup != config
            && backup != path,
    )?;
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600))?;
    require(run("cp", &["-p", &config, backup]))?;
    save(router, path, &config)?;
    publish_cache(path, backup)
}

pub(super) fn patch_dns(router: &Router, state: &str) -> Result<()> {
    let settings = router.settings()?;
    let dns =
        generator::dns::Dns::with_state(&settings, &read_json(state), true).map_err(|err| {
            if err.1.starts_with("DNS failover state") {
                log("warn", &err.1);
                Failure(2, String::new())
            } else {
                log(
                    "error",
                    "Cannot locate or build canonical DNS servers for failover",
                );
                failed()
            }
        })?;
    let path = settings.s("config_path");
    let mut cfg = read_json(&path);
    if !cfg.is_object() {
        log(
            "error",
            "Cannot read the current sing-box configuration for DNS failover",
        );
        return Err(failed());
    }
    for server in dns.servers.into_iter().take(2) {
        let Some(item) = cfg["dns"]["servers"]
            .as_array_mut()
            .and_then(|list| list.iter_mut().find(|s| s["tag"] == server["tag"]))
        else {
            log(
                "error",
                "Cannot locate or build canonical DNS servers for failover",
            );
            return Err(failed());
        };
        *item = server;
    }
    let old = fs::read(&path)?;
    let backup = Temp::new()?;
    let temp = Temp::new()?;
    checked_file(&backup.0, &old)?;
    require(fs::read(&backup.0)? == old)?;
    private_json(&temp.0, &cfg)?;
    let out = Temp::new()?;
    let (status, reason) = check(&temp.0, &out.0)?;
    if status != 0 {
        log(
            "error",
            &format!("DNS failover produced an invalid sing-box configuration: {reason}"),
        );
        return Err(failed());
    }
    let changed = old != fs::read(&temp.0)?;
    save(router, &temp.0, &path)?;
    if changed {
        println!("1\t{}", backup.keep());
    } else {
        println!("0");
    }
    Ok(())
}
