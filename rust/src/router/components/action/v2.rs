//! Opt-in offline bridge to the final, architecture-independent 2.x release.
//! It is deliberately outside the 3.x update catalog and version ordering.
use super::*;
use bundle::{Platform, Version, PACKAGES};

pub(super) const TAG: &str = "2.37.0";

#[derive(Clone, Copy)]
pub(super) enum Transition<'a> {
    From(&'a str),
    To(&'a str),
}

// An explicit apk removal may prune dependencies. Accept a simulation
// with exactly one operation on this version, or leave the journal intact.
fn only_core(plan: &str, version: &str) -> bool {
    let expected = format!("(1/1) Purging prokop-core ({version})");
    plan.lines().any(|line| line.trim() == expected)
}

// Official assets from https://github.com/Asofwar/prokop/releases/tag/2.37.0
// in PACKAGES[1..] order. Do not trust a manifest beside the input files.
const IPK: [&str; 3] = [
    "3ad102e2c4b80967f8e5fe1c0768e20a2027972b1085972137c517f1832c2878",
    "1e234c46754b307b700992e360ee9c95576e4b172502c72e1e770edbd02ea8b6",
    "e8c0255bdab664d6320b91d6a23dee7812d6f0c95b7c72f791bddf694ad54c74",
];
const APK: [&str; 3] = [
    "bcc9a4fc28a733e3acdaae08813fb6ce0bab482371703f585cdf688a346190eb",
    "cfad6a6c47bde3867aed5031324b1a1aeefc0387a4aa227d6fc92426037f655d",
    "832bd23d06fd55bf72a9dd6670845863681f4bcce74a56b7be2f25da5bf83779",
];

pub(super) fn hashes(apk: bool, ru: bool) -> &'static [&'static str] {
    let all = if apk { &APK } else { &IPK };
    &all[..2 + usize::from(ru)]
}

impl Action<'_> {
    fn v2_set(&self, dir: &str, ru: bool) -> Outcome<Vec<String>> {
        let ext = self.ext();
        PACKAGES[1..]
            .iter()
            .zip(hashes(self.apk, ru))
            .map(|(package, hash)| {
                let file = format!("{package}_{TAG}.{ext}");
                let src = Path::new(dir).join(&file);
                let dst = self.path(&file);
                if !fs::symlink_metadata(&src)
                    .is_ok_and(|m| m.is_file() && (1..=bundle::LIMIT).contains(&m.len()))
                {
                    return Err(format!("Missing or invalid {file}"));
                }
                fs::copy(&src, &dst).map_err(|e| e.to_string())?;
                if sha256(&dst) != *hash {
                    return Err(format!("Official Prokop {TAG} checksum mismatch: {file}"));
                }
                Ok(dst)
            })
            .collect()
    }

    pub(super) fn v2_transition(
        &mut self,
        platform: &Platform,
        transition: Transition<'_>,
        archive: &str,
        digest: &str,
        verify: bool,
    ) -> Outcome<()> {
        let [_, backend, _, lang] = self.installed_set()?;
        let ru = !lang.is_empty();
        let installed = Version::from_installed(&backend, self.ext());
        let (dir, current, next) = match transition {
            Transition::From(dir) => (dir, TAG, env!("CARGO_PKG_VERSION")),
            Transition::To(dir) => (
                dir,
                installed
                    .as_deref()
                    .ok_or("Expected an installed Prokop 3.x release")?,
                TAG,
            ),
        };
        if !self.matches_set(current, ru) {
            return Err(format!("Expected a complete Prokop {current} installation"));
        }
        let legacy = self.v2_set(dir, ru)?;
        let tag = if current == TAG { next } else { current };
        let modern = self.local_set(platform, tag, Path::new(archive), digest)?;
        if verify {
            println!("Verified Prokop {current} and {next} for {}", platform.arch);
            return Ok(());
        }
        if !executable(SB_BIN) || !exists(config_file()) {
            return Err(
                "An installed sing-box and a saved Prokop configuration are required".into(),
            );
        }
        let (new, old) = if next == TAG {
            (&legacy, &modern)
        } else {
            (&modern, &legacy)
        };
        self.change_set(current, next, new, old, ru)?;
        println!("Prokop {next} installed");
        Ok(())
    }

    // Only release the obsolete dedicated core after all 2.x packages
    // have switched. Never remove unrelated packages to resolve a conflict.
    pub(super) fn remove_v3_core(&mut self, ru: bool) -> Outcome<()> {
        let [core, backend, app, lang] = self.installed_set()?;
        if backend != TAG || app != TAG || lang != if ru { TAG } else { "" } {
            return Err("Incomplete Prokop 2.37.0 package set".into());
        }
        if core.is_empty() {
            return Ok(());
        }
        if Version::from_installed(&core, self.ext()).is_none() {
            return Err("Unrecognised prokop-core package".into());
        }
        let mut remove = if self.apk {
            let mut check = command(
                "apk",
                &[
                    "--no-network",
                    "--no-progress",
                    "--simulate",
                    "del",
                    PACKAGES[0],
                ],
            );
            check.env("LC_ALL", "C");
            if !capture(&mut check).is_some_and(|plan| only_core(&plan, &core)) {
                return Err("Could not confirm isolated removal of prokop-core".into());
            }
            command("apk", &["--no-network", "del", PACKAGES[0]])
        } else {
            command("opkg", &["remove", PACKAGES[0]])
        };
        if !self.logged("Removing the unused Prokop 3.x binary", &mut remove) {
            return Err("Failed to remove the Prokop 3.x binary".into());
        }
        Ok(())
    }
}

#[test]
fn only_purge_the_expected_unused_core() {
    let v = "3.0.0_pre8-r1";
    assert!(only_core(
        "(1/1) Purging prokop-core (3.0.0_pre8-r1)\nOK: 1 MiB in 1 packages",
        v
    ));
    for line in [
        "(1/2) Purging prokop-core (3.0.0_pre8-r1)",
        "(1/1) Purging prokop-core (3.0.0_pre7-r1)",
        "(1/1) Purging prokop (3.0.0_pre8-r1)",
        "OK",
    ] {
        assert!(!only_core(line, v));
    }
}
