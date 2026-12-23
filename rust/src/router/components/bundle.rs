//! One architecture, one ABI and one release for the entire package set.
//! No paths from an archive are used for filesystem operations.
use super::*;
use flate2::read::MultiGzDecoder;
use std::io::{BufReader, Read};

pub(super) const PACKAGES: [&str; 4] = [
    "prokop-core",
    "prokop",
    "luci-app-prokop",
    "luci-i18n-prokop-ru",
];
pub(super) const LIMIT: u64 = 32 * 1024 * 1024;
type Checked<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
enum Channel {
    Dev(u32),
    Rc(u32),
    Stable,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub(in crate::router) struct Version(u32, u32, Channel);

impl Version {
    pub(in crate::router) fn parse(tag: &str) -> Option<Self> {
        fn number(s: &str) -> Option<u32> {
            let n = s.parse::<u32>().ok()?;
            (s == n.to_string()).then_some(n)
        }
        let (base, release) = match tag.split_once('-') {
            None => (tag, Channel::Stable),
            Some((base, suffix)) => {
                let (channel, serial) = suffix.split_once('.')?;
                let n = number(serial)?;
                if n == 0 {
                    return None;
                }
                let channel = match channel {
                    "dev" => Channel::Dev(n),
                    "rc" => Channel::Rc(n),
                    _ => return None,
                };
                (base, channel)
            }
        };
        let mut parts = base.strip_prefix("3.")?.split('.');
        let ret = Self(number(parts.next()?)?, number(parts.next()?)?, release);
        parts.next().is_none().then_some(ret)
    }
    pub(super) fn channel(self) -> &'static str {
        match self.2 {
            Channel::Dev(_) => "dev",
            Channel::Rc(_) => "rc",
            Channel::Stable => "stable",
        }
    }

    pub(super) fn visible_to(self, installed: Option<Self>) -> bool {
        match self.2 {
            Channel::Stable => true,
            Channel::Rc(_) => installed.is_some_and(|v| v.2 != Channel::Stable),
            Channel::Dev(_) => installed.is_some_and(|v| matches!(v.2, Channel::Dev(_))),
        }
    }
    pub(super) fn internal(self, format: &str) -> String {
        let base = format!("3.{}.{}", self.0, self.1);
        match (self.2, format) {
            (Channel::Dev(n), "ipk") => format!("{base}~dev{n}-1"),
            (Channel::Dev(n), _) => format!("{base}_pre{n}-r1"),
            (Channel::Rc(n), "ipk") => format!("{base}~rc{n}-1"),
            (Channel::Rc(n), _) => format!("{base}_rc{n}-r1"),
            (Channel::Stable, "ipk") => format!("{base}-1"),
            (Channel::Stable, _) => format!("{base}-r1"),
        }
    }
    pub(super) fn from_installed(raw: &str, ext: &str) -> Option<String> {
        let value = if ext == "apk" {
            raw.strip_suffix("-r1")?
                .replace("_pre", "-dev.")
                .replace("_rc", "-rc.")
        } else {
            raw.strip_suffix("-1")?
                .replace("~dev", "-dev.")
                .replace("~rc", "-rc.")
        };
        (Self::parse(&value)?.internal(ext) == raw).then_some(value)
    }
}

#[derive(Clone, Debug)]
pub(super) struct Platform {
    pub arch: String,
    pub ext: String,
}
impl Platform {
    pub fn detect(ext: &str) -> Checked<Self> {
        let release = super::arch::system_release();
        let declared = arch::release(&release, "DISTRIB_ARCH").unwrap_or_default();
        let listed = match ext {
            "apk" => {
                // apk-tools may print its generic compile target. OpenWrt
                // stores the actual repository ABI in /etc/apk/arch.
                let configured = read(env_or("PROKOP_APK_ARCH_FILE", "/etc/apk/arch"));
                if configured.trim().is_empty() {
                    output("apk", &["--print-arch"])
                } else {
                    configured
                }
            }
            "ipk" => output("opkg", &["print-architecture"]),
            _ => return Err("Unknown package format".into()),
        };
        let arches = if ext == "ipk" {
            arch::opkg_arches(&listed)
        } else {
            listed.split_ascii_whitespace().collect()
        };
        let arch = if declared.is_empty() {
            arches.first().copied().unwrap_or_default()
        } else {
            declared
        };
        let supported = include_str!("../../../targets.txt")
            .lines()
            .any(|line| line.split_ascii_whitespace().next() == Some(arch));
        if !supported || (!arches.is_empty() && !arches.contains(&arch)) {
            return Err(format!(
                "Unsupported or conflicting OpenWrt package architecture: {arch} ({ext})"
            ));
        }
        Ok(Self {
            arch: arch.into(),
            ext: ext.into(),
        })
    }
    pub fn name(&self, tag: &str) -> String {
        format!("prokop-{tag}-{}-{}.tar.gz", self.arch, self.ext)
    }
    pub fn members(&self, version: Version, tag: &str) -> Vec<String> {
        let core = version.internal(&self.ext);
        PACKAGES
            .iter()
            .enumerate()
            .map(|(i, p)| {
                if i == 0 {
                    format!("{p}_{core}_{}.{}", self.arch, self.ext)
                } else {
                    format!("{p}_{tag}.{}", self.ext)
                }
            })
            .collect()
    }
    pub fn select(&self, doc: &Value, tag: &str) -> Option<release::Asset> {
        let v = Version::parse(tag)?;
        if doc["tag_name"] != tag
            || doc["draft"] == true
            || (v.2 == Channel::Stable && doc["prerelease"] == true)
        {
            return None;
        }
        let name = self.name(tag);
        if doc
            .items("assets")
            .iter()
            .filter(|a| a["name"] == name)
            .count()
            != 1
        {
            return None;
        }
        let asset = release::asset(doc, &self.arch, |s| s == name)?;
        (check_hash(&asset.hash) && asset.size <= LIMIT).then_some(asset)
    }

    pub fn unpack(&self, tag: &str, path: &Path, hash: &str, dir: &Path) -> Checked<Vec<String>> {
        let version = Version::parse(tag).ok_or("Invalid Prokop release tag")?;
        if !check_hash(hash)
            || !fs::symlink_metadata(path)
                .is_ok_and(|m| m.is_file() && m.len() > 0 && m.len() <= LIMIT)
        {
            return Err("Missing bundle, invalid size, or missing SHA-256".into());
        }
        if sha256(path.to_str().ok_or("Invalid archive path")?) != hash.to_ascii_lowercase() {
            return Err("Prokop bundle SHA-256 mismatch".into());
        }
        let members = self.members(version, tag);
        let files = members.iter().map(|s| dir.join(s)).collect::<Vec<_>>();
        let sums = extract(path, &members, &files)
            .map_err(|err| format!("Invalid {} bundle: {err}", self.name(tag)))?;
        if sums.lines().count() != members.len() {
            return Err("Invalid SHA256SUMS".into());
        }
        let mut paths = vec![];
        for (name, file) in members.iter().zip(files) {
            let file = file.to_str().ok_or("Invalid staging path")?;
            let sum = sha256(file);
            if sum.is_empty() || !sums.lines().any(|l| l == format!("{sum}  {name}")) {
                return Err(format!("Invalid or missing checksum for {name}"));
            }
            paths.push(file.to_owned());
        }
        Ok(paths)
    }
}

// The release writer emits only five flat regular files. Reject links,
// alternate names, PAX/GNU overrides, repeated entries and trailing data.
// Decode in a single bounded pass, including the gzip CRC.
fn extract(bundle: &Path, names: &[String], paths: &[PathBuf]) -> io::Result<String> {
    fn bad() -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, "invalid release archive")
    }
    fn octal(bytes: &[u8]) -> io::Result<u64> {
        let field = std::str::from_utf8(bytes)
            .map_err(|_| bad())?
            .trim_matches(['\0', ' ']);
        u64::from_str_radix(field, 8).map_err(|_| bad())
    }
    let reader = MultiGzDecoder::new(BufReader::new(fs::File::open(bundle)?));
    let mut stream = reader.take(LIMIT + 1);
    let mut sums = String::new();
    let mut seen = vec![false; names.len()];
    for _ in 0..=names.len() {
        let mut h = [0u8; 512];
        stream.read_exact(&mut h)?;
        let checksum = octal(&h[148..156])?;
        h[148..156].fill(b' ');
        let size = octal(&h[124..136])?;
        if !matches!(h[156], 0 | b'0')
            || h[157..257].iter().any(|&b| b != 0)
            || h[345..500].iter().any(|&b| b != 0)
            || h.iter().map(|&b| u64::from(b)).sum::<u64>() != checksum
            || size == 0
            || size > LIMIT
        {
            return Err(bad());
        }
        let name = std::str::from_utf8(&h[..100])
            .map_err(|_| bad())?
            .trim_end_matches('\0');
        let mut member = (&mut stream).take(size);
        if name == "SHA256SUMS" && sums.is_empty() && size <= 4096 {
            member.read_to_string(&mut sums)?;
        } else {
            let i = names.iter().position(|n| n == name).ok_or_else(bad)?;
            if seen[i] {
                return Err(bad());
            }
            seen[i] = true;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&paths[i])?;
            io::copy(&mut member, &mut file)?;
        }
        if member.limit() != 0 {
            return Err(bad());
        }
        let pad = (512 - size % 512) % 512;
        stream.read_exact(&mut h[..pad as usize])?;
        if h[..pad as usize].iter().any(|&b| b != 0) {
            return Err(bad());
        }
    }
    let mut tail = Vec::new();
    (&mut stream).take(65537).read_to_end(&mut tail)?;
    if stream.limit() == 0
        || !(1024..=65536).contains(&tail.len())
        || tail.len() % 512 != 0
        || tail.iter().any(|&b| b != 0)
        || !seen.iter().all(|v| *v)
        || sums.is_empty()
    {
        return Err(bad());
    }
    Ok(sums)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_candidates_sort_between_development_and_stable() {
        let rc = Version::parse("3.0.0-rc.1").unwrap();
        assert!(Version::parse("3.0.0-dev.4294967295").unwrap() < rc);
        assert!(rc < Version::parse("3.0.0-rc.10").unwrap());
        assert!(rc < Version::parse("3.0.0").unwrap());
        assert_eq!(rc.internal("ipk"), "3.0.0~rc1-1");
        assert_eq!(rc.internal("apk"), "3.0.0_rc1-r1");
        for tag in [
            "3.0.0-rc.0",
            "3.0.0-rc.01",
            "3.0.0-rc.4294967296",
            "3.0.0-rc1",
            "3.0.0-dev.1-rc.1",
        ] {
            assert!(Version::parse(tag).is_none(), "{tag}");
        }
    }

    #[test]
    fn tag_round_trip() {
        for tag in ["3.0.0-dev.10", "3.0.0-rc.1", "3.1.2"] {
            for ext in ["ipk", "apk"] {
                let v = Version::parse(tag).unwrap();
                assert_eq!(
                    Version::from_installed(&v.internal(ext), ext).as_deref(),
                    Some(tag)
                );
            }
        }
    }
}
