use super::*;
use release::Asset;

const SOURCE: &str = "raw.githubusercontent.com/Screamshow/Zapret-Manager/main/Zapret-Manager.sh";
const MANAGED: &str = "# Prokop Zapret-Manager launcher";
pub(super) const INSECURE:&str="The configured mirror uses http://; binaries and scripts are installed only from an https:// mirror";
fn launchers() -> [String; 2] {
    let dir = env_or("PROKOP_ZAPRET_MANAGER_BIN_DIR", "/usr/bin");
    [format!("{dir}/zms"), format!("{dir}/zmsA")]
}
pub(in crate::router) fn manager_installed() -> bool {
    launchers()
        .iter()
        .all(|path| executable(path) && managed(&read(path)))
}
fn managed(source: &str) -> bool {
    source.contains(MANAGED) || compat::managed_launcher(source)
}
pub(super) fn extract(cmd: &mut Command, path: &str) -> bool {
    let Ok(fd) = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    else {
        return false;
    };
    live(cmd.stdout(fd).stderr(Stdio::null())) && size(path) > 0
}

impl Action<'_> {
    fn label(&self) -> &str {
        if self.name == "byedpi" {
            "ByeDPI"
        } else {
            self.name
        }
    }
    fn resolve_optional(&self, arches: &[String], series: &str) -> Option<Asset> {
        match self.name {
            "byedpi" => release::byedpi(
                &self.github("DPITrickster/ByeDPI-OpenWrt", "?per_page=30")?,
                series,
                self.ext(),
                arches,
            ),
            "zapret2" => release::named(
                &self.github("remittor/zapret-openwrt", "?per_page=30")?,
                "zapret2 ",
                "zapret2",
                "zip",
                arches,
            ),
            _ => release::select(
                &self.github("remittor/zapret-openwrt", "/latest")?,
                arches,
                "zip",
                None,
            ),
        }
    }
    fn arches(&self, releases: &str) -> Vec<String> {
        let mut list = if self.apk {
            format!(
                "{} {}",
                read("/etc/apk/arch"),
                output("apk", &["--print-arch"])
            )
        } else {
            arch::opkg_arches(&output("opkg", &["print-architecture"])).join(" ")
        };
        list.push(' ');
        list.push_str(arch::release(releases, "DISTRIB_ARCH").unwrap_or_default());
        if list.trim().is_empty() {
            list = output("uname", &["-m"]);
        }
        arch::candidates(&list)
    }
    fn fetch_optional(&self, release: &Asset) -> Option<String> {
        let file = self.path(&release.name);
        if !self.download(&release.url, &file, &release.name, release.size, 0, 0) {
            return None;
        }
        if !self.verified(&file, &release.hash) {
            error(&format!(
                "Downloaded {} does not match its published sha256",
                release.name
            ));
            return None;
        }
        if self.name == "byedpi" {
            return Some(file);
        }
        let listing = output("unzip", &["-l", &file]);
        let inner = arch::zip(&listing, self.name, &release.arch, self.ext())?;
        let package = self.path(process::base(inner));
        extract(&mut command("unzip", &["-p", &file, inner]), &package).then_some(package)
    }
    fn optional_version(&self, provider: &str) -> String {
        self.router.text(provider, &["package-version"], || {
            providers::package_version(self.router, self.name)
        })
    }
    pub(super) fn install_optional(&mut self) -> Outcome {
        let label = self.label().to_owned();
        let releases = arch::system_release();
        let arches = self.arches(&releases);
        if arches.is_empty() {
            return Err("Failed to detect package architecture".into());
        }
        info(&format!(
            "Detected package architecture candidates: {}",
            arches.join(" ")
        ));
        let series = arch::release(&releases, "DISTRIB_RELEASE")
            .and_then(arch::series)
            .unwrap_or_default();
        let asset = retry(&format!("Resolving {label} package"), || {
            self.resolve_optional(&arches, series)
        })
        .ok_or_else(|| format!("Failed to resolve {label} package for this router architecture"))?;
        let provider = format!("providers/{}/runtime", self.name);
        let installed = self.ok(&provider, &["installed"]);
        let current = self.optional_version(&provider);
        let is_bye = self.name == "byedpi";
        let latest = if is_bye {
            arch::package_version(&asset.name, &asset.arch)
        } else {
            let v = arch::bundle_version(&asset.name, self.name == "zapret2");
            if v.is_empty() {
                asset.name.trim_end_matches(".zip")
            } else {
                v
            }
        };
        self.report.versions(&current, latest, &asset.page);
        if self.op == "check_update" {
            if !installed {
                return Err(format!("{label} is not installed"));
            }
            return if is_bye {
                self.checked(&current, latest)
            } else {
                self.checked(
                    arch::normalize(&current, true),
                    arch::normalize(latest, true),
                )
            };
        }
        if !is_bye && !self.ensure("unzip", "unzip") {
            return Err("Failed to install unzip".into());
        }
        self.update_packages(&format!(
            "Updating package lists before {label} installation"
        ));
        self.download_space(&label, asset.size, if is_bye { 2 } else { 3 })?;
        let path = self
            .fetch_optional(&asset)
            .ok_or_else(|| format!("Failed to download {label} package"))?;
        download::install_space(&label, size(&path).saturating_mul(3))?;
        self.stage("install");
        if !self.logged(
            &format!("Installing {label} package {}", process::base(&path)),
            &mut self.install_cmd(&[&path]),
        ) {
            return Err(format!("Failed to install {label} package{}", self.hint()));
        }
        let init = format!("/etc/init.d/{}", self.name);
        if exists(&init) {
            self.logged(
                &format!("Stopping standalone {} service", self.name),
                &mut command(&init, &["stop"]),
            );
            self.logged(
                &format!("Disabling standalone {} autostart", self.name),
                &mut command(&init, &["disable"]),
            );
        }
        let restarted = self.restart();
        clear();
        self.report.current = self.optional_version(&provider);
        if self.report.current.is_empty() {
            self.report.current = "unknown".into();
        }
        if !restarted {
            return Err(format!(
                "{label} package has been installed, but {}",
                self.refused_text()
            ));
        }
        self.report.status = "latest".into();
        self.report
            .changed(format!("{label} package has been installed"))
    }
    pub(super) fn remove_optional(&mut self) -> Outcome {
        let label = self.label().to_owned();
        let provider = format!("providers/{}/runtime", self.name);
        if !self.installed(self.name) {
            if self.ok(&provider, &["installed"]) {
                return Err(format!(
                    "{label} exists outside the package manager and was not removed automatically"
                ));
            }
            return Ok(format!("{label} is already removed"));
        }
        self.report.current = self.optional_version(&provider);
        if !self.logged(
            &format!("Removing {label} package"),
            &mut self.remove_cmd(self.name, false),
        ) {
            return Err(format!("Failed to remove {label} package"));
        }
        clear();
        if self.ok(&provider, &["installed"]) {
            return Err(format!(
                "{label} package was removed, but provider files are still present"
            ));
        }
        if !self.restart() {
            return Err(format!(
                "{label} package has been removed, but {}",
                self.refused_text()
            ));
        }
        self.report
            .changed(format!("{label} package has been removed"))
    }
    pub(super) fn insecure_mirror(&self) -> bool {
        let mirror = self.mirror();
        !mirror.is_empty() && !mirror.to_ascii_lowercase().starts_with("https://")
    }
    fn launcher(&self) -> (String, String) {
        let mirror = self.mirror();
        let (url, env) = if !mirror.is_empty() && !self.insecure_mirror() {
            (
                format!("{mirror}/zapret-manager/proxy/{SOURCE}"),
                format!("export ZAPRET_MANAGER_MIRROR={}\n", quoted(&mirror)),
            )
        } else {
            (format!("https://{SOURCE}"), String::new())
        };
        let script = format!(
            "#!/bin/sh\n{MANAGED}\n{env}exec sh <(wget -q -O - {}) \"$@\"\n",
            quoted(&url)
        );
        (script, url)
    }
    pub(super) fn reconcile(&self) -> bool {
        if self.insecure_mirror() {
            eprintln!("The configured mirror uses http://; Zapret-Manager launchers run the script from https://{SOURCE} instead");
        }
        let (script, _) = self.launcher();
        let mut ok = true;
        for path in launchers() {
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let old = read(&path);
            if old == script || !managed(&old) {
                continue;
            }
            let mode = meta.permissions().mode() & 0o777;
            if mode & 0o222 != 0 && replace(Path::new(&path), script.as_bytes(), mode).is_ok() {
                println!("Updated {path} for the current dependency mirror setting");
            } else {
                eprintln!("Failed to update {path} for the current dependency mirror setting");
                ok = false;
            }
        }
        ok
    }
    pub(super) fn install_manager(&mut self) -> Outcome {
        let paths = launchers();
        self.report.current = if exists(&paths[0]) {
            "installed"
        } else {
            "not installed"
        }
        .into();
        if self.insecure_mirror() {
            return Err(INSECURE.into());
        }
        let mirrored = !self.mirror().is_empty();
        let file = self.path("Zapret-Manager.sh");
        let (script, url) = self.launcher();
        if !self.download(&url, &file, "Zapret-Manager", 0, 0, 0) {
            return Err(if mirrored {
                "Failed to download Zapret-Manager from the mirror"
            } else {
                "Failed to download Zapret-Manager"
            }
            .into());
        }
        self.report.latest = read(file)
            .split_once("ZAPRET_MANAGER_VERSION=\"")
            .and_then(|(_, s)| s.split_once('"'))
            .map(|v| v.0)
            .filter(|s| !s.is_empty())
            .unwrap_or(if mirrored { "mirror" } else { "unknown" })
            .into();
        self.stage("install");
        let mut previous = Vec::new();
        for path in &paths {
            match fs::symlink_metadata(path) {
                Ok(meta) if meta.is_file() && managed(&read(path)) => {
                    previous.push(Some((read(path), meta.permissions().mode() & 0o777)))
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => previous.push(None),
                _ => {
                    return Err(format!(
                        "Existing {path} was not created by Prokop and was not replaced"
                    ))
                }
            }
        }
        for (index, path) in paths.iter().enumerate() {
            if replace(Path::new(path), script.as_bytes(), 0o755).is_err() {
                for (original, old) in paths.iter().zip(&previous).take(index) {
                    if let Some((data, mode)) = old {
                        let _ = replace(Path::new(original), data.as_bytes(), *mode);
                    } else {
                        remove_file(original);
                    }
                }
                return Err("Failed to install Zapret-Manager launchers".into());
            }
        }
        clear();
        self.report.status = "latest".into();
        self.report.page = url;
        self.report.changed(if mirrored {
            "Zapret-Manager has been installed from the Prokop mirror"
        } else {
            "Zapret-Manager has been installed"
        })
    }
    pub(super) fn remove_manager(&mut self) -> Outcome {
        let paths = launchers();
        for path in &paths {
            if fs::symlink_metadata(path).is_ok_and(|m| !m.is_file() || !managed(&read(path))) {
                return Err(format!(
                    "Existing {path} was not created by Prokop and was not removed"
                ));
            }
        }
        let mut removed = false;
        for path in &paths {
            if exists(path) {
                fs::remove_file(path).map_err(|_| format!("Failed to remove {path}"))?;
                removed = true;
            }
        }
        clear();
        self.report.current = "installed".into();
        self.report.changed(if removed {
            "Zapret-Manager launchers have been removed"
        } else {
            "Zapret-Manager launchers are already removed"
        })
    }
}
