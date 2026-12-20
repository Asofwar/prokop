//! Shared storage and transport for remote lists and sing-box rule sets.
//! Never publish a partial download, and leave room for the old file
//! until the same-directory rename commits its replacement.
use super::*;
use generator::dns::{host, port};
use std::{
    io::{BufRead, BufReader},
    net::IpAddr,
    os::unix::fs::{DirBuilderExt, MetadataExt},
};

pub(super) fn curl_quote(value: &str) -> String {
    format!(
        "\"{}\"",
        value
            .replace(['\r', '\n'], "")
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    )
}

pub(super) const RESERVE: u64 = 8 * 1024 * 1024;
pub(super) fn private_dir(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Err(io::Error::other("invalid cache directory"));
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}
pub(super) fn same_bytes(a: &Path, b: &Path) -> bool {
    fn check(a: &Path, b: &Path) -> io::Result<bool> {
        let mut a = BufReader::new(fs::File::open(a)?);
        let mut b = BufReader::new(fs::File::open(b)?);
        if a.get_ref().metadata()?.len() != b.get_ref().metadata()?.len() {
            return Ok(false);
        }
        loop {
            let (x, y) = (a.fill_buf()?, b.fill_buf()?);
            if x.is_empty() || y.is_empty() {
                return Ok(x.is_empty() && y.is_empty());
            }
            let n = x.len().min(y.len());
            if x[..n] != y[..n] {
                return Ok(false);
            }
            a.consume(n);
            b.consume(n);
        }
    }
    check(a, b).unwrap_or(false)
}
pub(super) fn allocated(path: &Path) -> Option<u64> {
    let meta = match fs::symlink_metadata(path) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Some(0),
        Err(_) => return None,
    };
    if meta.is_file() {
        return meta.blocks().checked_mul(512);
    }
    if !meta.is_dir() {
        return None;
    }
    let result = output("du", &["-sk", path.to_str()?]);
    decimal(result.split_whitespace().next()?)?.checked_mul(1024)
}
pub(super) fn available(path: &Path) -> Option<u64> {
    let result = output("df", &["-Pk", path.to_str()?]);
    decimal(result.lines().last()?.split_whitespace().nth(3)?)?.checked_mul(1024)
}

pub(super) fn list_root() -> PathBuf {
    env_or("PROKOP_PERSISTENT_LIST_CACHE_DIR", "/etc/prokop/list-cache").into()
}
pub(super) fn ruleset_root() -> PathBuf {
    env_or("PROKOP_RULESET_CACHE_DIR", "/etc/prokop/ruleset-cache").into()
}
pub(super) fn fits(root: &Path, target: &Path, bytes: u64) -> bool {
    let usage = || {
        allocated(&list_root())?
            .checked_add(allocated(&ruleset_root())?)?
            .checked_sub(allocated(target)?)?
            .checked_add(bytes)
    };
    let max = number_env("PROKOP_PERSISTENT_LIST_CACHE_MAX_BYTES", RESERVE);
    if usage().is_none_or(|v| v > max) {
        return false;
    }
    let free = decimal(&env_or("PROKOP_PERSISTENT_LIST_CACHE_AVAILABLE_BYTES", ""))
        .or_else(|| available(root));
    let reserve = number_env("PROKOP_PERSISTENT_LIST_CACHE_MIN_FREE_BYTES", RESERVE);
    free.and_then(|size| size.checked_sub(bytes))
        .is_some_and(|v| v >= reserve)
}
pub(super) fn fits_file(root: &Path, target: &Path, source: &Path) -> bool {
    allocated(source).is_some_and(|bytes| fits(root, target, bytes))
}

#[derive(Clone, Copy)]
pub(super) enum AnswerOrder {
    First,
    PreferV4,
}
pub(super) fn answer(lines: &str, order: AnswerOrder) -> Option<IpAddr> {
    answer_where(lines, order, &|_| true)
}
fn answer_where(
    lines: &str,
    order: AnswerOrder,
    allowed: &impl Fn(IpAddr) -> bool,
) -> Option<IpAddr> {
    let mut first_v6 = None;
    for line in lines
        .lines()
        .map(str::trim)
        .skip_while(|s| !s.starts_with("Name:"))
    {
        let Some((field, answer)) = line.strip_prefix("Address").and_then(|s| s.split_once(':'))
        else {
            continue;
        };
        if !field.trim().bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Some(ip) = answer
            .split_whitespace()
            .next()
            .and_then(|s| s.parse::<IpAddr>().ok())
            .filter(|ip| allowed(*ip))
        {
            if matches!(order, AnswerOrder::First) || ip.is_ipv4() {
                return Some(ip);
            }
            first_v6.get_or_insert(ip);
        }
    }
    first_v6
}

pub(super) fn resolve(url: &str, servers: &str, order: AnswerOrder) -> Option<String> {
    resolve_where(url, servers, order, |_| true)
}
pub(super) fn resolve_where(
    url: &str,
    servers: &str,
    order: AnswerOrder,
    allowed: impl Fn(IpAddr) -> bool,
) -> Option<String> {
    let name = host(url);
    if name.is_empty() || name.starts_with('-') || name.parse::<IpAddr>().is_ok() {
        return None;
    }
    let port = port(url, if url.starts_with("http://") { 80 } else { 443 });
    for ip in servers
        .split_whitespace()
        .map(host)
        .filter(|s| s.parse::<IpAddr>().is_ok())
    {
        // BusyBox may return non-zero for a failed AAAA lookup even
        // after a successful A lookup. Only the answer section matters.
        let Ok(output) = command("nslookup", &["-timeout=5", name, ip]).output() else {
            continue;
        };
        let data = &output.stdout[..output.stdout.len().min(16384)];
        match answer_where(&String::from_utf8_lossy(data), order, &allowed) {
            Some(IpAddr::V4(ip)) => return Some(format!("{name}:{port}:{ip}")),
            Some(IpAddr::V6(ip)) => return Some(format!("{name}:{port}:[{ip}]")),
            None => (),
        }
    }
    None
}

pub(super) fn limited_curl(path: &Path) -> Option<Command> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let reserve = number_env("PROKOP_LIST_DOWNLOAD_MIN_FREE_BYTES", RESERVE);
    let blocks = available(dir)?.checked_sub(reserve)? / 512;
    if blocks == 0 {
        return None;
    }
    // The shell only sets the resource limit. The URL, credentials and
    // destination remain individual arguments, never part of the script.
    Some(command(
        "sh",
        &[
            "-c",
            r#"ulimit -f "$1" || exit 1; shift; exec curl "$@""#,
            "prokop",
            &blocks.to_string(),
        ],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn address_order_ignores_the_resolver_itself() {
        assert_eq!(
            answer(
                "Address: 8.8.8.8\nName: test\nAddress 1: 2001:db8::1 x\nAddress 2: 192.0.2.5",
                AnswerOrder::PreferV4
            ),
            "192.0.2.5".parse().ok()
        );
        assert_eq!(
            answer(
                "Address: 8.8.8.8\nName: test\nAddress: ::1\nAddress: 192.0.2.5",
                AnswerOrder::First
            ),
            "::1".parse().ok()
        );
        assert!(answer("Address: 8.8.8.8\nSERVFAIL", AnswerOrder::First).is_none());
    }
}
