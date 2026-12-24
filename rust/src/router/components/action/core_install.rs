//! Stable/tiny use the signed feed. Extended is a release package or
//! a compressed binary. Stage everything before taking the router offline.
use super::*;
use release::Asset;
use singbox::service as daemon;

const EXT: &str = "sing-box-extended";
const TINY: &str = "sing-box-tiny";
const MAIN: &str = "sing-box";
const CRONET: &str = "/usr/lib/libcronet.so";

#[derive(Clone, Copy, PartialEq)]
enum Variant {
    Stable,
    Tiny,
    Extended,
    Compressed,
}
impl Variant {
    fn from(name: &str) -> Option<Self> {
        match name {
            "stable" => Some(Self::Stable),
            "tiny" => Some(Self::Tiny),
            "extended" => Some(Self::Extended),
            "extended-compressed" => Some(Self::Compressed),
            _ => None,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Tiny => "tiny",
            Self::Extended => "extended",
            Self::Compressed => "extended-compressed",
        }
    }
    fn package(self) -> &'static str {
        match self {
            Self::Stable => MAIN,
            Self::Tiny => TINY,
            Self::Extended => EXT,
            Self::Compressed => "",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Stable => "stable sing-box",
            Self::Tiny => "tiny sing-box",
            Self::Extended => EXT,
            Self::Compressed => "sing-box-extended compressed",
        }
    }
    fn extended(self) -> bool {
        matches!(self, Self::Extended | Self::Compressed)
    }
}

struct Candidate {
    target: Variant,
    path: String,
    library: Option<String>,
}
struct Backup {
    variant: String,
    marker: String,
    version: String,
    bin: Option<String>,
    library: Option<String>,
    init: Option<String>,
}
fn version(binary: &str, lib: &str) -> String {
    let mut cmd = command(binary, &["version"]);
    if !lib.is_empty() {
        cmd.env("LD_LIBRARY_PATH", lib);
    }
    capture(&mut cmd)
        .unwrap_or_default()
        .lines()
        .next()
        .and_then(|s| s.split_ascii_whitespace().next_back())
        .unwrap_or_default()
        .into()
}
// The package manager and tmpfs may be on separate filesystems. Write a
// sibling first, so an interrupted copy cannot become the live executable.
fn install_file(from: &str, to: &str, mode: u32) -> io::Result<()> {
    let staged = Temp(format!("{to}.prokop-new.{}", my_pid()));
    let mut f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&staged.0)?;
    let bytes = io::copy(&mut fs::File::open(from)?, &mut f)?;
    if bytes == 0 || bytes != size(from) {
        return Err(io::Error::other("incomplete copy"));
    }
    f.set_permissions(fs::Permissions::from_mode(mode))?;
    f.sync_all()?;
    drop(f);
    fs::rename(&staged.0, to)
}
fn keep(from: &str, to: &str, mode: u32) -> bool {
    fs::rename(from, to).is_ok()
        || (install_file(from, to, mode).is_ok() && fs::remove_file(from).is_ok())
}
fn backup(path: &str, other_dir: Option<&str>, mode: u32) -> Outcome<Option<String>> {
    if !exists(path) {
        return Ok(None);
    }
    let to = if let Some(dir) = other_dir {
        format!("{dir}/{}.prokop-backup", process::base(path))
    } else {
        format!("{path}.prokop-backup.{}", my_pid())
    };
    if !keep(path, &to, mode) {
        return Err(format!("Failed to backup current {}", process::base(path)));
    }
    Ok(Some(to))
}
impl Backup {
    fn prepare(a: &Action<'_>, variant: String, new: Variant) -> Outcome<Self> {
        let mut out = Self {
            marker: a.router.text(RUNTIME, &["read-variant-marker"], || {
                head(daemon::variant_path())
            }),
            version: a.router.text(RUNTIME, &["read-version-state"], || {
                head(daemon::version_path())
            }),
            variant,
            bin: None,
            library: None,
            init: None,
        };
        let tmp = (out.variant == "extended-compressed" && new != Variant::Compressed)
            .then_some(a.dir.as_str());
        if exists(SB_INIT) {
            let init = a.path("sing-box.init");
            install_file(SB_INIT, &init, 0o755)
                .map_err(|_| "Failed to backup current sing-box service")?;
            out.init = Some(init)
        }
        out.bin = backup(SB_BIN, tmp, 0o755)?;
        match backup(CRONET, tmp, 0o644) {
            Ok(file) => out.library = file,
            Err(e) => {
                if let Some(path) = &out.bin {
                    keep(path, SB_BIN, 0o755);
                }
                return Err(e);
            }
        }
        Ok(out)
    }
    fn discard(&self) {
        for file in [&self.bin, &self.library, &self.init].into_iter().flatten() {
            remove_file(file);
        }
    }
}
fn asset_for(doc: &Value, compressed: bool, apk: bool, mirror: &str) -> Option<Asset> {
    let tag = doc.s("tag_name").to_ascii_lowercase();
    if doc.on("draft")
        || doc.on("prerelease")
        || tag.is_empty()
        || ["alpha", "beta", "rc"]
            .iter()
            .any(|part| tag.contains(part))
    {
        return None;
    }
    let release = arch::system_release();
    let distrib = arch::release(&release, "DISTRIB_ARCH").unwrap_or_default();
    let target = if compressed {
        arch::suffix(output("uname", &["-m"]).trim(), distrib)?
    } else {
        distrib
    };
    let mut selected = release::extended(doc, target, if apk { "apk" } else { "ipk" }, compressed)?;
    selected.url = download::url(mirror, &selected.url);
    selected.page = download::url(mirror, &selected.page);
    Some(selected)
}
fn executable_version(ok: &str) -> bool {
    ok.contains("extended")
}
fn unpack(archive: &str, member: &str, target: &str, mode: u32) -> bool {
    optional::extract(
        &mut command("tar", &["-xzf", archive, "-O", member]),
        target,
    ) && fs::set_permissions(target, fs::Permissions::from_mode(mode)).is_ok()
}
impl Action<'_> {
    fn core_json(&self, query: &str) -> Option<Value> {
        let mirror = self.mirror();
        if mirror.is_empty() {
            return self.github("shtorm-7/sing-box-extended", query);
        }
        serde_json::from_str(&self.http(&format!("{mirror}{}", compat::mirrors::EXTENDED))).ok()
    }
    pub(super) fn core_releases(&self) -> Value {
        let doc = self.core_json("?per_page=30").unwrap_or_default();
        let releases = doc
            .as_array()
            .map_or_else(|| std::slice::from_ref(&doc), Vec::as_slice);
        let mirror = self.mirror();
        Value::Array(
            releases
                .iter()
                .filter_map(|r| {
                    let item = asset_for(r, false, self.apk, &mirror)?;
                    check_hash(&item.hash).then(
                        || json!({"tag":item.tag,"url":item.page,"published_at":r["published_at"]}),
                    )
                })
                .collect(),
        )
    }
    #[cfg(feature = "test-fixtures")]
    pub(super) fn test_extended(&mut self, compressed: bool, tag: &str) -> Result<Value> {
        self.tmp().map_err(invalid)?;
        let asset = self.extended_release(compressed, tag).ok_or_else(failed)?;
        let variant = if compressed {
            Variant::Compressed
        } else {
            Variant::Extended
        };
        let file = self.download_core(&asset, variant).map_err(invalid)?;
        Ok(
            json!({"name":asset.name,"url":asset.url,"page":asset.page,"tag":asset.tag,"sha256":sha256(&file)}),
        )
    }

    fn extended_release(&self, compressed: bool, tag: &str) -> Option<Asset> {
        if self.insecure_mirror() {
            error(optional::INSECURE);
            return None;
        }
        let query = if tag.is_empty() {
            "/latest".into()
        } else {
            format!("/tags/{tag}")
        };
        let asset = asset_for(
            &self.core_json(&query)?,
            compressed,
            self.apk,
            &self.mirror(),
        )?;
        if !tag.is_empty() && (tag != asset.tag || !check_hash(&asset.hash)) {
            error(&format!("sing-box-extended {tag} does not match the selected release or publishes no checksum for {}; refusing a pinned install",asset.name));
            return None;
        }
        Some(asset)
    }
    fn download_core(&self, asset: &Asset, target: Variant) -> Outcome<String> {
        let name = if target == Variant::Compressed {
            target.label()
        } else {
            "sing-box-extended package"
        };
        self.download_space(
            target.label(),
            asset.size,
            if target == Variant::Compressed { 3 } else { 2 },
        )?;
        let path = self.path(&asset.name);
        if !self.download(&asset.url, &path, &asset.name, asset.size, 1, 1) {
            return Err(format!("Failed to download {name}"));
        }
        if !self.verified(&path, &asset.hash) {
            return Err(format!("Downloaded {name} failed checksum verification"));
        }
        Ok(path)
    }
    fn extract_core(&self, archive: &str) -> Outcome<Candidate> {
        let target = Variant::Compressed;
        let paths = output("tar", &["-tzf", archive]);
        let find = |name: &str| {
            paths
                .lines()
                .map(str::trim)
                .find(|p| arch::member_safe(p) && process::base(p) == name)
        };
        let member = find(MAIN).ok_or("sing-box binary was not found in the downloaded archive")?;
        let path = self.file("sing-box.compressed");
        if !unpack(archive, member, &path, 0o755) {
            return Err(format!("Failed to extract {}", target.label()));
        }
        let library = if let Some(p) = find("libcronet.so") {
            let lib = self.path("libcronet.so");
            if !unpack(archive, p, &lib, 0o644) {
                return Err("Failed to extract libcronet.so from sing-box-extended archive".into());
            }
            Some(lib)
        } else {
            None
        };
        remove_file(archive);
        download::install_space(
            target.label(),
            size(&path) + library.as_ref().map_or(0, size),
        )?;
        Ok(Candidate {
            target,
            path,
            library,
        })
    }
    fn fetch_feed(&mut self, name: &str, latest: &str) -> Option<String> {
        let dir = self.path(&format!("feed-{name}"));
        fs::create_dir(&dir).ok()?;
        let mut cmd = if self.apk {
            // apk-tools 3.0.5 fetch takes a name. Check the resolved version before stopping services.
            command("apk", &["fetch", "-o", &dir, name])
        } else {
            let mut cmd = command("opkg", &["download", name]);
            cmd.current_dir(&dir);
            cmd
        };
        self.stage("download");
        if !self.logged(
            &format!("Downloading {name} package"),
            cmd.stdin(Stdio::null()),
        ) {
            return None;
        }
        let mut files = fs::read_dir(dir).ok()?;
        let path = files.next()?.ok()?.path();
        if files.next().is_some()
            || (self.apk && path.file_name()?.to_str()? != format!("{name}-{latest}.apk"))
            || !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() > 0)
        {
            return None;
        }
        path.to_str().map(String::from)
    }
    fn refresh_feed(&mut self, label: &str) -> Outcome<()> {
        if !self.update_packages(&format!(
            "Updating package lists before {label} installation"
        )) {
            return Err("Failed to update package lists".into());
        }
        Ok(())
    }
    fn prepare_feed(&mut self, target: Variant, bin: &str) -> Outcome<Option<Candidate>> {
        let name = target.package();
        let current = self.installed_version(name);
        self.report.current = if current.is_empty() || self.ok(RUNTIME, &["is-extended", bin]) {
            bin.into()
        } else {
            current.clone()
        };
        let mut latest = self.available_version(name);
        if self.op != "check_update" {
            self.report.latest.clone_from(&latest);
            self.refresh_feed(name)?;
            latest = self.available_version(name);
        }
        if latest.is_empty() {
            latest = current;
        }
        if latest.is_empty() {
            return Err(format!(
                "Failed to resolve {} package version",
                target.label()
            ));
        }
        self.report.latest = latest.clone();
        if self.op == "check_update" {
            if target == Variant::Tiny && !self.ok(RUNTIME, &["is-tiny", bin]) {
                return Err("sing-box-tiny is not installed".into());
            }
            return Ok(None);
        }
        let path = self.fetch_feed(name, &latest).ok_or_else(|| {
            format!(
                "Failed to download the {name} package; the current sing-box was kept{}",
                self.hint()
            )
        })?;
        download::install_space(target.label(), size(&path).saturating_mul(3))?;
        Ok(Some(Candidate {
            target,
            path,
            library: None,
        }))
    }
    fn prepare_extended(&mut self, target: Variant, bin: &str) -> Outcome<Option<Candidate>> {
        let compressed = target == Variant::Compressed;
        let label = if compressed {
            target.label()
        } else {
            "sing-box-extended package"
        };
        self.report.current = bin.to_owned();
        let release = self
            .extended_release(compressed, &self.tag)
            .ok_or_else(|| format!("Failed to resolve {label} release"))?;
        self.report
            .versions(bin, arch::normalize(&release.tag, false), &release.page);
        if self.op == "check_update" {
            if !self.ok(RUNTIME, &["is-extended", bin]) {
                return Err("sing-box-extended is not installed".into());
            }
            if compressed && !self.ok(RUNTIME, &["marker-is", target.name()]) {
                return Err("sing-box-extended compressed is not installed".into());
            }
            self.report.current = arch::normalize(bin, false).into();
            return Ok(None);
        }
        let path = self.download_core(&release, target)?;
        if compressed {
            return self.extract_core(&path).map(Some);
        }
        download::install_space(EXT, size(&path).saturating_mul(3))?;
        self.refresh_feed(label)?;
        if !self.dependencies(&path, EXT) {
            return Err("Failed to install required sing-box dependencies; the current sing-box variant was kept".into());
        }
        Ok(Some(Candidate {
            target,
            path,
            library: None,
        }))
    }

    fn conflicts(&mut self, target: Variant) -> bool {
        [EXT, TINY, MAIN]
            .into_iter()
            .filter(|pkg| *pkg != target.package())
            .all(|pkg| {
                self.remove_conflict(
                    pkg,
                    &format!("Removing {pkg} before {} installation", target.label()),
                )
            })
    }
    fn install_candidate(&mut self, c: &Candidate) -> Outcome {
        let target = c.target;
        let label = target.label();
        let name = target.package();
        let _ = daemon::disable(self.router, true);
        if !self.conflicts(target) {
            return Err(format!(
                "Failed to remove conflicting package before {label} installation"
            ));
        }
        self.stage("install");
        match target {
            Variant::Compressed => {
                daemon::install(self.router).map_err(|_| {
                    format!("Failed to install managed sing-box service for {label}")
                })?;
                install_file(&c.path, SB_BIN, 0o755)
                    .map_err(|_| format!("Failed to install {label} binary"))?;
                if let Some(lib) = &c.library {
                    install_file(lib, CRONET, 0o644)
                        .map_err(|_| format!("Failed to install libcronet.so for {label}"))?;
                }
            }
            Variant::Extended => {
                if !self.logged(
                    &format!(
                        "Installing sing-box-extended package {}",
                        process::base(&c.path)
                    ),
                    &mut self.install_cmd(&[&c.path]),
                ) {
                    return Err(format!(
                        "Failed to install sing-box-extended package{}",
                        self.hint()
                    ));
                }
            }
            _ => {
                info(&format!("Installing {label} package"));
                if !self.install_fetched(name, &c.path)
                    && !self.replace_package(name, &self.report.latest)
                {
                    return Err(format!("{label} package installation failed"));
                }
            }
        }
        remove_file(&c.path);
        let v = version(SB_BIN, if target.extended() { "/usr/lib" } else { "" });
        if target.extended() {
            if !executable_version(&v) {
                return Err(format!("Installed {label} failed validation"));
            }
        } else {
            if v.is_empty() {
                return Err(format!(
                    "{label} package was installed, but sing-box binary is not available"
                ));
            }
            if self.ok(RUNTIME, &["is-extended", &v]) {
                return Err(format!("{label} package was installed, but the active binary is still sing-box-extended"));
            }
        }
        if !self.ok(RUNTIME, &["write-variant-marker", target.name()])
            || !self.ok(RUNTIME, &["write-version-state", &v])
        {
            return Err(format!(
                "Failed to save the installed {label} variant and version"
            ));
        }
        if !self.restart() || !self.wait_core() {
            if exists(service_init()) && !self.refused {
                silent(
                    command(&service_init(), &["stop"])
                        .env("PROKOP_STOP_SOURCE", "component")
                        .env("PROKOP_STOP_CLEANUP", "1"),
                );
            }
            return Err(format!(
                "{label} was installed but Prokop did not start cleanly"
            ));
        }
        Ok(v)
    }
    fn restore_package(&mut self, old: Variant) -> bool {
        if !self.conflicts(old) {
            return false;
        }
        match old {
            Variant::Stable | Variant::Tiny => {
                self.replace_package(old.package(), &self.available_version(old.package()))
            }
            Variant::Extended => {
                let Some(release) = self.extended_release(false, "") else {
                    return false;
                };
                let Ok(file) = self.download_core(&release, old) else {
                    return false;
                };
                silent(&mut self.install_cmd(&[&file]))
                    && executable_version(&version(SB_BIN, "/usr/lib"))
            }
            Variant::Compressed => true,
        }
    }
    fn restore_core(&mut self, b: &Backup, target: Variant) -> bool {
        self.stage("rollback");
        let old = Variant::from(&b.variant);
        if !target.package().is_empty() {
            self.remove_conflict(target.package(), "Removing failed sing-box installation");
        }
        let _ = daemon::disable(self.router, true);
        let managed = old.is_some_and(|v| v != Variant::Compressed);
        let package_ok = old.is_some_and(|v| self.restore_package(v));
        if managed && !package_ok {
            warn("Package rollback failed; restoring the previous sing-box binary backup");
        }
        let mut ok = if let Some(bin) = &b.bin {
            keep(bin, SB_BIN, 0o755)
        } else if managed {
            package_ok
        } else {
            remove_file(SB_BIN);
            !exists(SB_BIN)
        };
        if let Some(lib) = &b.library {
            ok &= keep(lib, CRONET, 0o644)
        } else if !managed || target.extended() {
            remove_file(CRONET)
        }
        ok &= self.ok(RUNTIME, &["restore-variant-marker", &b.marker]);
        ok &= self.ok(RUNTIME, &["restore-version-state", &b.version]);
        if let Some(init) = &b.init {
            ok &= install_file(init, SB_INIT, 0o755).is_ok();
        } else if managed
            && self.apk
            && exists("/etc/init.d/sing-box.apk-new")
            && (!exists(SB_INIT) || daemon::installed())
        {
            ok &= keep("/etc/init.d/sing-box.apk-new", SB_INIT, 0o755);
        } else if b.marker == "extended-compressed" || (!exists(SB_INIT) && size(SB_BIN) > 0) {
            ok &= daemon::install(self.router).is_ok();
        }
        if ok {
            b.discard();
        }
        clear();
        ok
    }
    pub(super) fn sing_box(&mut self) -> Outcome {
        let variant = self.router.text(RUNTIME, &["variant"], || {
            daemon::Binary::new(self.router).variant().to_owned()
        });
        let previous = Variant::from(&variant).unwrap_or(Variant::Stable);
        if !self.tag.is_empty() && self.op == "install" && !previous.extended() {
            return Err("Pinned releases require the extended variant; clear the pin or install extended explicitly".into());
        }
        let target = match self.op {
            "install_extended" | "install_version" => Variant::Extended,
            "install_extended_compressed" => Variant::Compressed,
            "install_stable" => Variant::Stable,
            "install_tiny" => Variant::Tiny,
            _ => previous,
        };
        let current = self.router.text(RUNTIME, &["version"], || {
            daemon::Binary::new(self.router).version()
        });
        let candidate = if target.extended() {
            self.prepare_extended(target, &current)?
        } else {
            self.prepare_feed(target, &current)?
        };
        let Some(c) = candidate else {
            let order = self.compare(&self.report.current, &self.report.latest)?;
            return self.report.compare(self.name, order);
        };
        self.stop_core()?;
        // Running both copies to validate the compressed build can exhaust
        // RAM. Only the staged executable is run, after the previous stop.
        if target == Variant::Compressed && !executable_version(&version(&c.path, &self.dir)) {
            return Err(format!("Downloaded {} failed validation", target.label()));
        }
        let saved = Backup::prepare(self, variant, target)?;
        let v = match self.install_candidate(&c) {
            Ok(v) => v,
            Err(msg) => {
                let restored = self.restore_core(&saved, target);
                return Err(if restored {
                    format!("{msg}; previous sing-box variant was restored")
                } else {
                    format!("{msg} and previous sing-box variant could not be restored")
                });
            }
        };
        saved.discard();
        clear();
        self.report.changed =
            target == Variant::Compressed || self.report.current != v || previous != target;
        self.report.current = v;
        self.report.status = "latest".into();
        Ok(format!("{} has been installed", target.label()))
    }
}
