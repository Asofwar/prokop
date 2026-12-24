//! Entrypoint for a standalone, verified prokop-core on an OpenWrt router.
use super::*;
use crate::router::config::Options as _;
use std::io::BufReader;
mod import;
use bundle::{Platform, Version};

const USAGE: &str = "prokop-core install [--lang en|ru] [--sing-box tiny|stable|extended]
    [--mirror URL] [--allow-low-space-tiny] [--confirm-legacy-migration]
    [--bundle ARCHIVE --sha256 HEX] [--previous ARCHIVE --previous-sha256 HEX]
    [--verify-only] [--offline] [--recover]
    --offline --bundle ARCHIVE --sha256 HEX --previous-v2 DIR [--verify-only]
    --offline --restore-v2 DIR --previous ARCHIVE --previous-sha256 HEX [--verify-only]";
const TAG: &str = env!("CARGO_PKG_VERSION");

#[derive(Default)]
struct Options<'a> {
    language: &'a str,
    variant: &'a str,
    mirror: Option<&'a str>,
    tiny: bool,
    migrate: bool,
    bundle: &'a str,
    hash: &'a str,
    previous: &'a str,
    previous_hash: &'a str,
    v2: Option<v2::Transition<'a>>,
    verify: bool,
    offline: bool,
    recover: bool,
}
impl<'a> Options<'a> {
    fn parse(args: &[&'a str]) -> Outcome<Self> {
        let mut input = args.iter().copied();
        let mut opts = Self::default();
        while let Some(arg) = input.next() {
            let (key, inline) = arg
                .split_once('=')
                .map_or((arg, None), |(k, v)| (k, Some(v)));
            let mut value = || {
                inline
                    .or_else(|| input.next())
                    .filter(|s| !s.is_empty() && !s.starts_with("--"))
                    .ok_or_else(|| format!("Missing value for {key}"))
            };
            match key {
                "--lang" | "--language" => opts.language = value()?,
                "--sing-box" => opts.variant = value()?,
                "--mirror" => opts.mirror = Some(value()?),
                "--bundle" => opts.bundle = value()?,
                "--sha256" => opts.hash = value()?,
                "--previous" => opts.previous = value()?,
                "--previous-v2" if opts.v2.is_none() => {
                    opts.v2 = Some(v2::Transition::From(value()?))
                }
                "--restore-v2" if opts.v2.is_none() => opts.v2 = Some(v2::Transition::To(value()?)),
                "--previous-sha256" => opts.previous_hash = value()?,
                "--allow-low-space-tiny" if inline.is_none() => opts.tiny = true,
                "--confirm-legacy-migration" if inline.is_none() => opts.migrate = true,
                "--verify-only" if inline.is_none() => opts.verify = true,
                "--offline" if inline.is_none() => opts.offline = true,
                "--recover" if inline.is_none() => opts.recover = true,
                _ => return Err(format!("Unknown option {key}")),
            }
        }
        if !matches!(opts.language, "" | "ru" | "en")
            || !matches!(opts.variant, "" | "tiny" | "stable" | "extended")
        {
            return Err(USAGE.into());
        }
        for (path, digest) in [
            (opts.bundle, opts.hash),
            (opts.previous, opts.previous_hash),
        ] {
            if path.is_empty() != digest.is_empty() || (!path.is_empty() && !check_hash(digest)) {
                return Err("Local archives require a SHA-256 digest".into());
            }
        }
        let settings = opts.migrate
            || opts.tiny
            || !opts.language.is_empty()
            || !opts.variant.is_empty()
            || opts.mirror.is_some();
        if let Some(transition) = opts.v2 {
            let valid = match transition {
                v2::Transition::From(_) => !opts.bundle.is_empty() && opts.previous.is_empty(),
                v2::Transition::To(_) => opts.bundle.is_empty() && !opts.previous.is_empty(),
            };
            if !valid || !opts.offline || opts.recover || settings {
                return Err(USAGE.into());
            }
        } else if opts.recover {
            if opts.verify || !opts.bundle.is_empty() || !opts.previous.is_empty() || settings {
                return Err("Use --recover by itself".into());
            }
        } else if (opts.verify || opts.offline) && opts.bundle.is_empty() {
            return Err("A local bundle is required".into());
        }
        Ok(opts)
    }
}

pub(in crate::router) fn install(router: &Router, args: &[&str]) -> Result<u8> {
    if matches!(args, ["-h" | "--help"]) {
        println!("{USAGE}");
        return Ok(0);
    }
    let opts = Options::parse(args).map_err(invalid)?;
    let mut job = Action::new(router, &["action", "prokop", "install", TAG]);
    job.offline = opts.offline || opts.recover;
    if let Err(error) = job.installer(&opts) {
        // The stop hook may have stopped the service and returned an error.
        // A pending transaction, in contrast, must go through recovery first.
        if job.upgrading && job.running && !upgrade::recovery().join("pending").exists() {
            job.restart_failed();
        }
        return Err(invalid(error));
    }
    Ok(0)
}

impl Action<'_> {
    fn source_set(
        &self,
        platform: &Platform,
        tag: &str,
        path: &str,
        hash: &str,
        offline: bool,
    ) -> Outcome<Vec<String>> {
        if !path.is_empty() {
            self.local_set(platform, tag, Path::new(path), hash)
        } else if !offline {
            let asset = self.published(tag, platform)?;
            self.fetch_set(platform, &asset)
        } else {
            Err(format!(
                "Offline update requires a verified {} rollback archive",
                platform.name(tag)
            ))
        }
    }
    fn installer(&mut self, options: &Options<'_>) -> Outcome<()> {
        let platform = Platform::detect(self.ext())?;
        if !options.verify {
            check_system(self.ext())?;
            if output("id", &["-u"]).trim() != "0" {
                return Err("Root privileges are required".into());
            }
            fs::create_dir_all(state_dir()).map_err(|e| e.to_string())?;
            let dir = runtime_file("UPDATES_LOCK_DIR", "component-action.lock");
            if !lock::acquire(&dir, &my_pid()) {
                return Err("Another component action is running".into());
            }
            self.lock = dir;
        }
        self.tmp()?;
        if !options.verify {
            if upgrade::recovery()
                .join("pending")
                .try_exists()
                .map_err(|e| e.to_string())?
            {
                self.recover_set()?;
                println!("Previous release restored");
                return Ok(());
            }
            if options.recover {
                return Err("No pending upgrade".into());
            }
        }
        if let Some(transition) = options.v2 {
            if import::pending()?.is_some() {
                return Err("Finish the pending configuration import first".into());
            }
            let (archive, hash) = match transition {
                v2::Transition::From(_) => (options.bundle, options.hash),
                v2::Transition::To(_) => (options.previous, options.previous_hash),
            };
            return self.v2_transition(&platform, transition, archive, hash, options.verify);
        }
        let target_set = || -> Outcome<_> {
            let files = self.source_set(
                &platform,
                TAG,
                options.bundle,
                options.hash,
                options.offline,
            )?;
            println!(
                "Verified {} packages for {} ({})",
                files.len(),
                platform.arch,
                self.ext()
            );
            Ok(files)
        };
        if options.verify {
            return target_set().map(drop);
        }
        if uci::pending(&uci::package(), "PROKOP_UPGRADE_UCI_SAVEDIR") {
            return Err("Save or discard pending Prokop changes before installation".into());
        }
        let [core, raw, app, language] = self.installed_set()?;
        let current = Version::from_installed(&raw, self.ext());
        let pending = import::pending()?;
        let import = if pending.is_some() {
            None
        } else {
            import::Source::detect(self, options.migrate)?
        };
        if !raw.is_empty() && current.is_none() && !raw.starts_with("2.") {
            return Err(format!("Unsupported installed Prokop version {raw}"));
        }
        if current.is_some() && import.is_some() {
            return Err("Multiple active installations. Keep the Prokop configuration or import the other configuration separately".into());
        }
        let online = options.bundle.is_empty() && pending.is_none();
        if online && current.as_deref().and_then(Version::parse) > Version::parse(TAG) {
            return Err(format!("Installed Prokop {raw} is newer than {TAG}. Use a verified local bundle to downgrade."));
        }
        let clean = raw.is_empty() && import.is_none() && pending.is_none();
        let variant = self.variant(options, clean, current.is_some())?;
        if online
            && current.as_deref() == Some(TAG)
            && core == raw
            && app == raw
            && (language == raw || (language.is_empty() && options.language != "ru"))
            && options.previous.is_empty()
            && options.mirror.is_none()
            && env::var_os("PROKOP_MIRROR_BASE_URL").is_none()
        {
            // A previous run can have installed the full package set before
            // a dependency download failed. Retry just the missing step.
            self.install_variant(variant)?;
            println!("Prokop {TAG} is already installed. LuCI → Services → Prokop");
            return Ok(());
        }
        let files = target_set()?;
        let ru = !language.is_empty()
            || self.russian(options, clean)
            || pending.as_ref().is_some_and(|s| s.ru);
        let old = if let Some(v) = current.as_deref().filter(|_| pending.is_none()) {
            self.source_set(
                &platform,
                v,
                options.previous,
                options.previous_hash,
                options.offline,
            )?
        } else {
            vec![]
        };
        let mirror = options
            .mirror
            .map(str::to_owned)
            .or_else(|| env::var("PROKOP_MIRROR_BASE_URL").ok());
        if options.offline && mirror.as_ref().is_some_and(|m| !m.is_empty()) {
            return Err("Cannot enable a dependency mirror in offline mode".into());
        }
        if !options.offline {
            let base = mirror
                .as_deref()
                .map_or_else(|| self.mirror(), |s| s.trim_end_matches('/').to_owned());
            self.constants["PROKOP_MIRROR_BASE_URL"] = json!(base);
            if !feeds::reconcile(Path::new("/"), &base, false).map_err(|e| e.1)? {
                let manager = if self.apk { "apk" } else { "opkg" };
                let status = download::watch(&mut command(manager, &["update"]), 180, || {});
                if status != 0 {
                    return Err(format!("{manager} update failed ({status})"));
                }
            }
        }
        if let Some(tag) = current.as_deref().filter(|_| pending.is_none()) {
            self.change_set(tag, TAG, &files, &old, ru)?;
            self.install_variant(variant)?;
        } else {
            let source = match pending {
                Some(active) => Some(active),
                None => import.map(|s| s.prepare(self)).transpose()?,
            };
            self.first_install(&files, source, ru, !raw.is_empty(), variant)?;
        }
        if let Some(ref url) = mirror {
            self.save_mirror(url.trim_end_matches('/'))?;
        }
        println!("Prokop {TAG} installed. LuCI → Services → Prokop");
        Ok(())
    }

    fn save_mirror(&self, base: &str) -> Outcome<()> {
        let mut db = self.router.cursor().map_err(|e| e.1)?;
        let key = "prokop.settings.mirror_base_url";
        if !db.open("prokop", &config_file()) {
            return Err("Could not read the installed configuration".into());
        }
        let ok = if base.is_empty() {
            !db.exists(key).unwrap_or(true) || db.delete(key).unwrap_or(false)
        } else {
            db.set(key, base).unwrap_or(false)
        };
        if !ok || !db.save() {
            return Err("Could not save the dependency mirror".into());
        }
        Ok(())
    }
    fn russian(&self, options: &Options<'_>, clean: bool) -> bool {
        if ["luci-i18n-forkop-ru", "luci-i18n-podkop-plus-ru"]
            .iter()
            .any(|name| self.installed(name))
        {
            return true;
        }
        if !options.language.is_empty() {
            return options.language == "ru";
        }
        let lang = self
            .router
            .cursor()
            .and_then(|mut db| db.get("luci.main.lang"))
            .unwrap_or_default();
        let ru = lang.split(['_', '-']).next() == Some("ru");
        if clean && !options.offline {
            match ask("Язык LuCI / Language [1 — Русский, 2 — English] ").as_deref()
            {
                Some("1" | "ru") => return true,
                Some("2" | "en") => return false,
                _ => (),
            }
        }
        ru || (clean && matches!(lang.as_str(), "" | "auto"))
    }
    fn variant(&self, options: &Options<'_>, clean: bool, updating: bool) -> Outcome<&'static str> {
        if (updating && !options.bundle.is_empty())
            || executable(SB_BIN)
            || which("sing-box").is_some()
            || ["sing-box", "sing-box-extended", "sing-box-tiny"]
                .iter()
                .any(|p| self.installed(p))
        {
            return Ok("");
        }
        if options.offline {
            return Err("Install sing-box before offline installation".into());
        }
        let mut choice = options.variant.to_owned();
        if (clean || updating) && choice.is_empty() {
            choice = ask("sing-box [1 — tiny, 2 — stable, 3 — extended] ").unwrap_or_default();
        }
        let mut variant = match choice.as_str() {
            "1" | "tiny" | "" => "install_tiny",
            "2" | "stable" => "install_stable",
            "3" | "extended" => "install_extended",
            _ => return Err("Invalid sing-box variant".into()),
        };
        if variant != "install_tiny"
            && download::available("/usr").is_some_and(|free| free < 32 * 1024)
        {
            if options.tiny || confirm("Low storage. Use sing-box-tiny instead?") {
                variant = "install_tiny"
            } else {
                return Err("Insufficient space for this sing-box variant".into());
            }
        }
        Ok(variant)
    }
    fn install_variant(&mut self, variant: &'static str) -> Outcome<()> {
        if !variant.is_empty() {
            self.name = "sing_box";
            self.op = variant;
            self.sing_box()?;
        }
        Ok(())
    }
    fn conflict(&mut self) -> Outcome<()> {
        let conflicts = ["luci-app-passwall", "luci-app-passwall2", "nextdns"];
        if let Some(name) = conflicts.iter().find(|n| self.installed(n)) {
            return Err(format!(
                "Resolve conflicting package {name} before installing"
            ));
        }
        if !self.installed("https-dns-proxy") {
            return Ok(());
        }
        if !confirm("Remove https-dns-proxy and its LuCI packages?") {
            return Err("https-dns-proxy removal was not confirmed".into());
        }
        for name in [
            "luci-i18n-https-dns-proxy-ru",
            "luci-app-https-dns-proxy",
            "https-dns-proxy",
        ] {
            if self.installed(name)
                && !run(
                    if self.apk { "apk" } else { "opkg" },
                    &[if self.apk { "del" } else { "remove" }, name],
                )
            {
                return Err(format!("Could not remove {name}"));
            }
        }
        Ok(())
    }
    fn first_install(
        &mut self,
        files: &[String],
        mut import: Option<import::Import>,
        ru: bool,
        upgrading: bool,
        variant: &'static str,
    ) -> Outcome<()> {
        let files: Vec<_> = files[..if ru { 4 } else { 3 }]
            .iter()
            .map(String::as_str)
            .collect();
        let budget = upgrade::space_error(&files, &[]);
        if !budget.is_empty() {
            return Err(budget);
        }
        if exists(config_file()) {
            upgrade::backup()?
        }

        self.conflict()?;
        let mut preflight = self.set_cmd(&files, true, false);
        let mut install_cmd = self.set_cmd(&files, false, false);
        if !self.logged("Checking Prokop installation", &mut preflight) {
            return Err(format!("Package preflight failed: {}", self.last.trim()));
        }
        let enabled = upgrading && quiet(&service_init(), &["enabled"]);
        self.running = upgrading && self.running_now();
        if let Some(state) = &import {
            state.pause()?;
        }
        if upgrading {
            self.capture_before_upgrade();
            self.stop_for_upgrade()?;
        }
        let result = (|| {
            if !self.logged("Installing Prokop", &mut install_cmd) || !self.matches_set(TAG, ru) {
                return Err(format!("Package installation failed: {}", self.last.trim()));
            }
            if let Some(state) = &import {
                state.apply(self)?;
            }
            self.install_variant(variant)?;
            let ready = ["check-requirements", "validate-runtime"]
                .iter()
                .all(|mode| self.ok("config/validator", &[mode]));
            if import.is_some() && !ready {
                return Err("Imported configuration did not pass validation".into());
            }
            if let Some(state) = &mut import {
                state.finalize(self)?;
            }
            let enabled = enabled || import.as_ref().is_some_and(|s| s.enabled);
            let start = self.running || import.as_ref().is_some_and(|s| s.running);
            if !run(
                &service_init(),
                &[if enabled && ready {
                    "enable"
                } else {
                    "disable"
                }],
            ) {
                return Err("Could not restore the boot policy".into());
            }
            if !ready {
                eprintln!(
                    "Startup disabled. Review the configuration in LuCI before enabling Prokop."
                )
            } else if start && !self.running_now() && !self.start_wait("start", "") {
                return Err("Prokop failed to start".into());
            }
            if let Some(state) = &import {
                state.finish()?;
            }
            upgrade::refresh();
            clear();
            Ok(())
        })();
        if result.is_err() {
            if let Some(state) = &import {
                state.resume();
            }
        }
        result
    }
}
fn check_system(ext: &str) -> Outcome<()> {
    let os = arch::system_release();
    let release = feeds::release_value(&os, "DISTRIB_RELEASE");
    let target = feeds::release_value(&os, "DISTRIB_TARGET");
    let major = release.split('.').next().and_then(decimal);
    if target.is_empty()
        || !match ext {
            "ipk" => release.starts_with("24.10."),
            "apk" => major.is_some_and(|n| n >= 25) || release == "SNAPSHOT",
            _ => false,
        }
    {
        return Err(format!(
            "Unsupported OpenWrt release {release} or package manager ({ext})"
        ));
    }
    Ok(())
}
fn ask(prompt: &str) -> Option<String> {
    let mut terminal = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok()?;
    terminal.write_all(prompt.as_bytes()).ok()?;
    terminal.flush().ok()?;
    let mut reply = String::new();
    BufReader::new(terminal).read_line(&mut reply).ok()?;
    Some(reply.trim().to_owned())
}
fn confirm(prompt: &str) -> bool {
    ask(&format!("{prompt} [y/N] "))
        .is_some_and(|a| matches!(a.to_lowercase().as_str(), "y" | "yes" | "д" | "да"))
}

#[test]
fn v2_options_require_an_explicit_offline_transition() {
    let digest = "1".repeat(64);
    let good = [
        "--offline",
        "--bundle",
        "new",
        "--sha256",
        &digest,
        "--previous-v2",
        "dir",
    ];
    assert!(Options::parse(&good).is_ok());
    assert!(Options::parse(&good[1..]).is_err());
    assert!(Options::parse(&["--previous-v2", "dir", "--recover"]).is_err());
    let down = [
        "--offline",
        "--restore-v2",
        "dir",
        "--previous",
        "old",
        "--previous-sha256",
        &digest,
    ];
    assert!(Options::parse(&down).is_ok());
    assert!(Options::parse(&down[..3]).is_err());
    for more in [
        &["--lang", "ru"][..],
        &["--recover"],
        &["--previous-v2", "dir"],
        &["--bundle", "new", "--sha256", &digest],
    ] {
        assert!(Options::parse(&[&down[..], more].concat()).is_err());
    }
}
