use super::*;
use std::os::unix::fs::symlink;

pub(super) fn clock(event: &str, level: &str) -> Result<u8> {
    if matches!(event, "step" | "stratum" | "periodic") {
        if let Some(level) = decimal(level).filter(|n| *n < 16) {
            let file = env_or("PROKOP_CLOCK_MARKER", "/var/run/prokop/time-synced");
            replace(
                Path::new(&file),
                format!("stratum={level}\nat={}\naction={event}\n", now().as_secs()).as_bytes(),
                0o600,
            )?;
        }
    }
    Ok(0)
}

pub(super) fn package_action(argument: &str) -> bool {
    let empty = |key| env_or(key, "").is_empty();
    empty("IPKG_INSTROOT")
        && (!empty("PKG_ROOT") || !empty("APK_SCRIPT"))
        && empty("PROKOP_START_REQUEST")
        && argument.is_empty()
}

pub(super) fn links(op: &str) -> Result<u8> {
    require(matches!(op, "enable" | "disable"))?;
    if package_action("") {
        return Ok(0);
    }
    let root = env_or("IPKG_INSTROOT", "");
    let dir = PathBuf::from(env_or("PROKOP_RC_D_DIR", &format!("{root}/etc/rc.d")));
    if op == "disable" {
        if root.is_empty() && retry::deferred().is_none() {
            retry::cancel(&retry::pidfile());
        }
        for file in fs::read_dir(&dir)? {
            let file = file?;
            let name = file.file_name();
            let b = name.as_encoded_bytes();
            if matches!(b,[b'S'|b'K',b'0'..=b'9',b'0'..=b'9',rest @ ..] if rest==b"prokop")
                && file.file_type()?.is_symlink()
            {
                fs::remove_file(file.path())?;
            }
        }
    } else {
        for name in ["S99prokop", "K01prokop"] {
            let link = dir.join(name);
            if fs::read_link(&link).as_deref().ok() == Some(Path::new("../init.d/prokop")) {
                continue;
            }
            if let Ok(m) = fs::symlink_metadata(&link) {
                require(m.is_symlink())?;
            }
            let candidate = dir.join(format!(".{name}.{}", stamp()));
            symlink("../init.d/prokop", &candidate)?;
            if let Err(err) = fs::rename(&candidate, link) {
                remove_file(candidate);
                return Err(err.into());
            }
        }
    }
    Ok(0)
}
