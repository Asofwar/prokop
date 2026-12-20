//! Package manager boundary. Do not install an opkg download unless its
//! hash occurs in the router's own package index under the requested name.
use super::*;
use download::watch;
use flate2::read::MultiGzDecoder;
use std::io::{BufRead, BufReader};

fn lists_dir() -> PathBuf {
    let path = env_or("PROKOP_OPKG_LISTS_DIR", "");
    if !path.is_empty() {
        return path.into();
    }
    for line in read("/etc/opkg.conf").lines() {
        let mut fields = line.split_ascii_whitespace();
        if fields.next() == Some("lists_dir") {
            if let Some(dir) = fields.nth(1) {
                return dir.into();
            }
        }
    }
    "/var/opkg-lists".into()
}
fn contains_hash(src: impl BufRead, name: &str, wanted: &str) -> io::Result<bool> {
    let (mut matches, mut found) = (false, false);
    // Consume the entire stream so a corrupt gzip trailer is not accepted.
    for line in src.lines() {
        let line = line?;
        if line.is_empty() {
            matches = false;
        }
        if let Some(v) = line.strip_prefix("Package:") {
            matches = v.trim() == name;
        }
        if matches
            && line
                .strip_prefix("SHA256sum:")
                .is_some_and(|s| s.trim().eq_ignore_ascii_case(wanted))
        {
            found = true;
        }
    }
    Ok(found)
}
fn in_feed(name: &str, wanted: &str) -> bool {
    if !check_hash(wanted) {
        return false;
    }
    for file in fs::read_dir(lists_dir()).into_iter().flatten().flatten() {
        if file.path().extension().is_some_and(|s| s == "sig") || !file.path().is_file() {
            continue;
        }
        let Ok(fd) = fs::File::open(file.path()) else {
            continue;
        };
        let mut reader = BufReader::new(fd);
        let result = if reader
            .fill_buf()
            .is_ok_and(|s| s.starts_with(&[0x1f, 0x8b]))
        {
            contains_hash(BufReader::new(MultiGzDecoder::new(reader)), name, wanted)
        } else {
            contains_hash(reader, name, wanted)
        };
        if result.unwrap_or(false) {
            return true;
        }
    }
    false
}
fn valid(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|v| v.is_ascii_alphanumeric() || matches!(v, b'.' | b'_' | b'+' | b'-'))
}
impl Action<'_> {
    pub(super) fn ext(&self) -> &'static str {
        if self.apk {
            "apk"
        } else {
            "ipk"
        }
    }
    pub(super) fn installed(&self, name: &str) -> bool {
        if self.apk {
            quiet("apk", &["info", "-e", name])
        } else if self.router.installed() {
            crate::router::packages::opkg(name).is_some()
        } else {
            self.ok("core/packages", &["opkg-installed", name])
        }
    }
    pub(super) fn installed_version(&self, name: &str) -> String {
        if self.router.installed() {
            return if self.apk {
                crate::router::packages::apk(name)
            } else {
                crate::router::packages::opkg(name)
            }
            .unwrap_or_default();
        }
        self.out(
            "core/packages",
            &[
                if self.apk {
                    "apk-version"
                } else {
                    "opkg-version"
                },
                name,
            ],
        )
    }
    pub(super) fn available_version(&self, name: &str) -> String {
        if self.apk {
            return self.out("core/packages", &["apk-available-version", name]);
        }
        output("opkg", &["list", name])
            .lines()
            .find_map(|line| {
                let mut fields = line.split_ascii_whitespace();
                if fields.next()? == name && fields.next()? == "-" {
                    Some(fields.next()?.into())
                } else {
                    None
                }
            })
            .unwrap_or_default()
    }
    pub(super) fn update_packages(&mut self, label: &str) -> bool {
        self.stage("lists");
        let program = if self.apk { "apk" } else { "opkg" };
        let timeout = number_env("PROKOP_PKG_LIST_UPDATE_TIMEOUT", 180);
        let retries = number_env("PROKOP_PKG_LOCK_RETRIES", 15);
        info(label);
        for attempt in 0..=retries {
            let tmp = Temp(self.file("package-lists"));
            let Ok(out) = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&tmp.0)
            else {
                return false;
            };
            let Ok(err) = out.try_clone() else {
                return false;
            };
            let code = watch(
                command(program, &["update"])
                    .stdin(Stdio::null())
                    .stdout(out)
                    .stderr(err),
                timeout,
                || {},
            );
            self.last = read(&tmp.0);
            for line in self.last.lines().filter(|l| !l.trim().is_empty()) {
                info(line);
            }
            if code == 0 {
                return true;
            }
            if code == 124 {
                warn(&format!("{program} update did not finish in {timeout} s"));
                return false;
            }
            if attempt >= retries
                || ![
                    "Could not lock",
                    "Unable to lock database",
                    "Resource temporarily unavailable",
                ]
                .iter()
                .any(|msg| self.last.contains(msg))
            {
                warn(&format!("{label} failed with exit code {code}"));
                return false;
            }
            info(&format!(
                "Package database is locked; retrying ({}/{retries})",
                attempt + 1
            ));
            quiet("sleep", &["2"]);
        }
        false
    }
    pub(super) fn add(&self, name: &str) -> Command {
        if self.apk {
            command("apk", &["add", name])
        } else {
            command("opkg", &["install", name])
        }
    }
    pub(super) fn ensure(&mut self, bin: &str, pkg: &str) -> bool {
        which(bin).is_some()
            || self.update_packages(&format!("Updating package lists before installing {pkg}"))
                && self.logged(
                    &format!("Installing bootstrap package {pkg}"),
                    &mut self.add(pkg),
                )
    }
    pub(super) fn install_cmd(&self, files: &[&str]) -> Command {
        let mut cmd = if self.apk {
            command("apk", &["add", "--allow-untrusted"])
        } else {
            command(
                "opkg",
                &["install", "--force-overwrite", "--force-downgrade"],
            )
        };
        cmd.args(files).stdin(Stdio::null());
        cmd
    }
    pub(super) fn remove_cmd(&self, name: &str, core: bool) -> Command {
        let mut cmd = if self.apk {
            if core {
                command("apk", &["del", "--force-broken-world", name])
            } else {
                command("apk", &["del", name])
            }
        } else {
            command("opkg", &["remove", "--force-depends", name])
        };
        cmd.stdin(Stdio::null());
        cmd
    }
    pub(super) fn remove_conflict(&mut self, name: &str, label: &str) -> bool {
        if !self.installed(name) {
            info(label);
            return true;
        }
        self.logged(label, &mut self.remove_cmd(name, true))
    }
    fn downgrade(&self, name: &str, spec: &str) -> bool {
        if !self.apk {
            return silent(
                command(
                    "opkg",
                    &[
                        "install",
                        "--force-overwrite",
                        "--force-reinstall",
                        "--force-downgrade",
                        spec,
                    ],
                )
                .stdin(Stdio::null()),
            ) || silent(
                command("opkg", &["install", "--force-downgrade", spec]).stdin(Stdio::null()),
            );
        }
        let mut cmd = command("apk", &["add"]);
        if self.installed(name) {
            cmd.args(["--force-reinstall", "--upgrade"]);
        }
        if !silent(cmd.arg(spec).stdin(Stdio::null())) {
            return false;
        }
        if !silent(&mut self.add(name)) {
            warn(&format!(
                "Could not unpin {name} in /etc/apk/world; apk upgrade will keep this version"
            ));
        }
        true
    }
    pub(super) fn replace_package(&self, name: &str, version: &str) -> bool {
        if self.apk {
            !version.is_empty() && self.downgrade(name, &format!("{name}={version}"))
        } else {
            self.downgrade(name, name)
        }
    }
    pub(super) fn install_fetched(&self, name: &str, file: &str) -> bool {
        if !exists(file) {
            return false;
        }
        if !self.apk && !in_feed(name, &sha256(file)) {
            warn(&format!("The downloaded {name} package is not listed in the package feed index; installing it from the feed"));
            return false;
        }
        self.downgrade(name, file)
    }
    pub(super) fn dependencies(&mut self, path: &str, name: &str) -> bool {
        if self.apk {
            return true;
        }
        let ok = self.logged(
            "Checking sing-box package dependencies",
            &mut command(
                "opkg",
                &[
                    "--noaction",
                    "--force-space",
                    "install",
                    "--force-overwrite",
                    "--force-downgrade",
                    path,
                ],
            ),
        );
        let mut deps = vec![];
        let mut pending = None;
        for line in self.last.lines().map(str::trim) {
            let item = if ok {
                line.strip_prefix("Installing ")
                    .and_then(|s| s.split_once(" ("))
                    .map(|v| v.0)
            } else {
                if let Some(pkg) = line.strip_suffix(':').filter(|s| valid(s)) {
                    pending = Some(pkg);
                }
                if line.contains("masked in: --no-network") {
                    pending.take()
                } else {
                    None
                }
            };
            if let Some(dep) = item.filter(|s| valid(s) && *s != name) {
                if !deps.iter().any(|s| s == dep) {
                    deps.push(dep.to_string());
                }
            }
        }
        (ok || !deps.is_empty())
            && deps.iter().all(|dep| {
                self.logged(
                    &format!("Installing required sing-box dependency {dep}"),
                    &mut self.add(dep),
                )
            })
    }
    pub(super) fn hint(&self) -> &'static str {
        let lower = self.last.to_ascii_lowercase();
        if lower.contains("no space left on device")
            || lower.contains("enospc")
            || lower.contains("not enough space")
            || lower.contains("not enough free space")
            || lower.contains("only have ") && lower.contains("kb available")
        {
            ": the router ran out of storage space"
        } else {
            ""
        }
    }
}
