//! Repository changes are planned from a snapshot. Package scripts already
//! run under the manager's database lock and must never refresh it recursively.
use super::*;

const OFFICIAL: &str = "https://downloads.openwrt.org/releases/";
const FORMER: [&str; 2] = ["mirror.infotechtg.ru/", "mirror.51343.ru/"];
const APK: &str = "etc/apk/repositories";
const LISTS: &str = "etc/apk/repositories.d";
const OPKG: &str = "etc/opkg/distfeeds.conf";
const OBSOLETE: [&str; 2] = [
    "etc/apk/repositories.d/forkop.list",
    "etc/apk/keys/forkop-mirror.pem",
];

fn former(text: &str) -> bool {
    FORMER.iter().any(|host| {
        ["https://", "http://"]
            .iter()
            .any(|scheme| text.contains(&format!("{scheme}{host}")))
    })
}
pub(super) fn release_value(data: &str, key: &str) -> String {
    data.lines()
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| k.trim() == key)
        .map(|(_, v)| v.trim().trim_matches(['\'', '"']).to_owned())
        .unwrap_or_default()
}

fn platform(root: &Path, base: &str, apk: bool) -> Result<()> {
    let os = read(root.join("etc/openwrt_release"));
    let row = ["DISTRIB_TARGET", "DISTRIB_ARCH", "DISTRIB_RELEASE"].map(|k| release_value(&os, k));
    if row.iter().any(String::is_empty) {
        return Ok(());
    }
    let tmp = Temp::new()?;
    let file = tmp.0.as_str();
    let url = format!("{base}/openwrt/forkop-platforms.tsv");
    let curl = env_or("PROKOP_MIGRATION_CURL_BIN", "curl");
    let downloaded = if which(&curl).is_some() {
        quiet(
            &curl,
            &[
                "-fsSL",
                "--connect-timeout",
                "15",
                "--max-time",
                "60",
                "--max-filesize",
                "1048576",
                &url,
                "-o",
                file,
            ],
        )
    } else {
        quiet("wget", &["-q", "-T", "60", "-O", file, &url])
    };
    if !downloaded || !fs::metadata(file).is_ok_and(|m| m.len() <= 1_048_576) {
        return Err(invalid("mirror platform index unavailable"));
    }
    let format = if apk { "apk" } else { "ipk" };
    if !read(file).lines().any(|line| {
        line.split_whitespace()
            .take(4)
            .eq(row.iter().map(String::as_str).chain([format]))
    }) {
        return Err(invalid(format!(
            "mirror does not list {} {format}",
            row.join(" ")
        )));
    }
    Ok(())
}

fn normalize(path: &str) -> String {
    // Older mirrors used vNN.x/vNN.nn.n/<target>/<subtarget> or
    // vNN.x/vNN.nn.n/<arch>/<feed>/packages.adb.
    let parts: Vec<_> = path.trim_end_matches('/').split('/').collect();
    let [series, version, first, second, tail @ ..] = parts.as_slice() else {
        return path.into();
    };
    let version = version.strip_prefix('v').unwrap_or(version);
    if series
        .strip_prefix('v')
        .and_then(|v| v.strip_suffix(".x"))
        .and_then(num)
        .is_none()
        || version.split('.').count() != 3
        || !version.split('.').all(|n| num(n).is_some())
        || first.is_empty()
        || second.is_empty()
    {
        return path.into();
    }
    match tail {
        [] => format!("{version}/targets/{first}/{second}/packages"),
        ["packages", "packages.adb"] => {
            format!("{version}/targets/{first}/{second}/packages/packages.adb")
        }
        ["packages.adb"] => format!("{version}/packages/{first}/{second}/packages.adb"),
        _ => path.into(),
    }
}
fn rewrite(text: &str, base: &str) -> String {
    let tree = if base.is_empty() {
        OFFICIAL.into()
    } else {
        format!("{base}/openwrt/releases/")
    };
    let mut out = String::with_capacity(text.len());
    for token in text.split_inclusive(char::is_whitespace) {
        let url = token.trim_end();
        let Some((host, path)) = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
            .and_then(|s| s.split_once('/'))
        else {
            out.push_str(token);
            continue;
        };
        let rest = if FORMER.iter().any(|h| h.strip_suffix('/') == Some(host)) {
            path.strip_prefix("openwrt/releases/")
        } else if !base.is_empty()
            && matches!(host, "downloads.openwrt.org" | "archive.openwrt.org")
        {
            path.strip_prefix("releases/")
        } else if !base.is_empty() {
            path.strip_prefix("pub/software/openwrt/releases/")
                .or_else(|| url.strip_prefix(&tree))
        } else {
            None
        };
        if let Some(rest) = rest {
            out.push_str(&tree);
            out.push_str(&normalize(rest));
            out.push_str(&token[url.len()..]);
        } else {
            out.push_str(token)
        }
    }
    out
}

fn files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = vec![
        root.join(OPKG),
        root.join("etc/opkg/customfeeds.conf"),
        root.join(APK),
    ];
    let dir = root.join(LISTS);
    if dir.try_exists()? {
        for item in fs::read_dir(dir)? {
            let path = item?.path();
            if path.extension().is_some_and(|x| x == "list") && path != root.join(OBSOLETE[0]) {
                paths.push(path);
            }
        }
    }
    paths.sort();
    Ok(paths)
}

fn content(root: &Path, path: &Path) -> Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
        Ok(meta)
            if meta.is_file()
                && meta.len() <= 4 * 1024 * 1024
                && path.canonicalize()?.starts_with(root) =>
        {
            Ok(Some(fs::read_to_string(path)?))
        }
        _ => Err(invalid(format!("unsafe feed file {}", path.display()))),
    }
}
struct Change {
    path: PathBuf,
    before: String,
    after: String,
    saved: Option<String>,
    consume: bool,
}
fn backup(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".pre-forkop-mirror");
    name.into()
}
#[derive(Default)]
pub(super) struct Plan(Vec<Change>);
impl Plan {
    fn push(&mut self, root: &Path, path: PathBuf, base: &str) -> Result<()> {
        let Some(before) = content(root, &path)? else {
            return Ok(());
        };
        let off = base.is_empty();
        if off && !former(&before) {
            return Ok(());
        }
        let mut after = rewrite(&before, base);
        let saved = content(root, &backup(&path))?;
        if off && former(&after) {
            if let Some(clean) = saved.as_ref().filter(|v| !former(v)) {
                after.clone_from(clean)
            } else {
                eprintln!("Prokop mirror: {} still names a former upstream mirror outside its OpenWrt release feeds",path.display());
            }
        }
        if before != after {
            let consume = off && !former(&after);
            self.0.push(Change {
                path,
                before,
                after,
                saved,
                consume,
            });
        }
        Ok(())
    }
    fn write(&self, root: &Path, save: bool, check: impl FnOnce() -> bool) -> Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        let signal = interrupt::Interrupt::new()?;
        let mut done = 0;
        let result = (|| {
            for change in &self.0 {
                let path = &change.path;
                if signal.stopped()
                    || content(root, path)?.as_ref() != Some(&change.before)
                    || content(root, &backup(path))? != change.saved
                {
                    return Err(invalid(format!(
                        "interrupted or changed feed {}",
                        path.display()
                    )));
                }
                if save && change.saved.is_none() {
                    durable(backup(path), &change.before, 0o600)?;
                }
                done += 1;
                durable(path, &change.after, 0o644)?;
            }
            if signal.stopped() || !check() || signal.stopped() {
                return Err(invalid("feed update interrupted or index unavailable"));
            }
            Ok(())
        })();
        if let Err(e) = result {
            let mut restored = done > 0;
            for change in self.0[..done].iter().rev() {
                let path = &change.path;
                let current = content(root, path).ok().flatten();
                if current.as_ref() != Some(&change.before)
                    && (current.as_ref() != Some(&change.after)
                        || durable(path, &change.before, 0o644).is_err())
                {
                    restored = false;
                    eprintln!("Prokop mirror: could not safely restore {}", path.display());
                    continue;
                }
                if save
                    && change.saved.is_none()
                    && content(root, &backup(path)).ok().flatten().as_ref() == Some(&change.before)
                {
                    remove_file(backup(path));
                }
            }
            if restored {
                eprintln!("Prokop mirror: the previous feeds were restored");
            }
            return Err(e);
        }
        for change in &self.0 {
            if change.consume
                && change.saved.is_some()
                && content(root, &backup(&change.path))? == change.saved
            {
                fs::remove_file(backup(&change.path))?;
            }
        }
        Ok(())
    }
}

pub(super) fn cleanup(root: &Path) -> Result<()> {
    for name in OBSOLETE {
        let path = root.join(name);
        if let Some(parent) = path.parent().filter(|p| p.is_dir()) {
            if !parent.canonicalize()?.starts_with(root) {
                return Err(invalid("unsafe repository directory"));
            }
            match fs::remove_file(path) {
                Ok(()) => println!("Removed the former upstream Forkop package source {name}"),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(())
}
pub(super) fn reconcile(root: &Path, base: &str, postinst: bool) -> Result<bool> {
    cleanup(root)?;
    let apk = env_or("PROKOP_MIGRATION_APK_BIN", "apk");
    let opkg = env_or("PROKOP_MIGRATION_OPKG_BIN", "opkg");
    let (manager, is_apk) = if which(&apk).is_some() {
        (apk, true)
    } else if which(&opkg).is_some() {
        (opkg, false)
    } else {
        return Ok(false);
    };
    let base = base.trim_end_matches('/');
    let on = !base.is_empty();
    let paths = if on {
        if !base
            .strip_prefix("https://")
            .or_else(|| base.strip_prefix("http://"))
            .is_some_and(|host| !host.starts_with('/') && !host.is_empty())
            || !base
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._~:/%-".contains(&b))
        {
            return Err(invalid("invalid mirror URL"));
        }
        platform(root, base, is_apk)?;
        if is_apk {
            vec![root.join(APK), root.join(LISTS).join("distfeeds.list")]
        } else {
            vec![root.join(OPKG)]
        }
    } else {
        files(root)?
    };
    let mut plan = Plan::default();
    for path in paths {
        plan.push(root, path, base)?;
    }
    if plan.0.is_empty() {
        return Ok(false);
    }
    let refresh = || postinst || quiet(&manager, &["update"]);
    plan.write(root, on, || !on || refresh())?;
    if on {
        println!("OpenWrt package feeds now use {base}");
    } else {
        println!("OpenWrt package feeds no longer use the former upstream mirror");
        if !refresh() {
            eprintln!("Prokop mirror: refresh the package index with {manager} update");
            return Ok(false);
        }
    }
    Ok(!postinst)
}
pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    if args != ["reconcile"] {
        return Err(invalid("expected reconcile"));
    }
    if env_or("PROKOP_INSTALL_OFFLINE", "") == "1" {
        return Ok(0);
    }
    let root = fs::canonicalize(env_or("PROKOP_MIGRATION_ROOT", "/"))?;
    let base = env::var("PROKOP_MIRROR_BASE_URL")
        .unwrap_or_else(|_| router.settings().unwrap_or_default().s("mirror_base_url"));
    if let Err(Failure(_, msg)) =
        reconcile(&root, &base, env_or("PROKOP_PACKAGE_POSTINST", "") == "1")
    {
        eprintln!("Prokop mirror: {msg}");
    }
    Ok(0)
}

impl Plan {
    /// Resolve every original before stopping services. An unreadable
    /// original must never turn a full uninstall into a partial one.
    pub(super) fn originals(root: &Path, mirror: &str) -> Result<Self> {
        let mut plan = Self::default();
        let prefix = mirror.trim_end_matches('/');
        let mirrored =
            |s: &str| former(s) || (!prefix.is_empty() && s.contains(&format!("{prefix}/")));
        for path in files(root)? {
            let Some(before) = content(root, &path)? else {
                continue;
            };
            let saved = content(root, &backup(&path))?;
            let after = if let Some(clean) = saved.as_ref().filter(|s| !mirrored(s)) {
                clean.clone()
            } else if mirrored(&before) {
                let rom = root
                    .join("rom")
                    .join(path.strip_prefix(root).map_err(|_| failed())?);
                content(root, &rom)?
                    .filter(|s| !mirrored(s))
                    .ok_or_else(|| {
                        invalid(format!(
                            "Cannot restore original repositories: {}",
                            path.display()
                        ))
                    })?
            } else {
                continue;
            };
            plan.0.push(Change {
                path,
                before,
                after,
                saved,
                consume: true,
            });
        }
        Ok(plan)
    }
    pub(super) fn restore(self, root: &Path) -> Result<()> {
        self.write(root, false, || true)?;
        cleanup(root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_unrelated_feeds_and_whitespace() {
        let text = "src/gz a https://mirror.51343.ru.evil/openwrt/releases/1 \r\n#other\t";
        assert_eq!(rewrite(text, ""), text);
        assert_eq!(
            rewrite(
                " \thttps://archive.openwrt.org/releases/23.05.1/\r\n",
                "https://local"
            ),
            " \thttps://local/openwrt/releases/23.05.1/\r\n"
        );
    }
}
