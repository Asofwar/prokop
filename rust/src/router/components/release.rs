//! Selection works on the parsed release, so a tag and its assets are
//! always from the same response. TSV is only used by the public CLI.
use super::*;

pub(super) fn ok(doc: &Value) -> bool {
    let msg = doc.s("message");
    !doc.is_null()
        && !msg.contains("API rate limit")
        && !msg.contains("rate limit exceeded")
        && msg != "Not Found"
}

pub(super) fn field(s: &str) -> bool {
    !s.chars().any(char::is_control)
}

#[derive(Default, Clone)]
pub(super) struct Asset {
    pub arch: String,
    pub name: String,
    pub url: String,
    pub page: String,
    pub tag: String,
    pub hash: String,
    pub size: u64,
}

impl Asset {
    pub(super) fn tsv(self, with_tag: bool) -> String {
        let mut fields = vec![self.arch, self.name, self.url, self.page];
        if with_tag {
            fields.push(self.tag);
        }
        fields.join("\t")
    }
}

// An absent GitHub digest is allowed for some optional components.
// Malformed metadata or two different published hashes must fail closed.
fn digest(asset: &Value) -> Option<String> {
    let mut hash = String::new();
    for key in ["sha256", "digest"] {
        if asset[key].is_null() {
            continue;
        }
        let text = asset[key].as_str()?.to_ascii_lowercase();
        let value = if key == "digest" {
            text.strip_prefix("sha256:")?
        } else {
            &text
        };
        if !check_hash(value) || (!hash.is_empty() && hash != value) {
            return None;
        }
        hash = value.into();
    }
    Some(hash)
}
pub(super) fn asset(release: &Value, arch: &str, select: impl Fn(&str) -> bool) -> Option<Asset> {
    let page = release.s("html_url");
    let tag = release.s("tag_name");
    if !field(&page) || !field(&tag) {
        return None;
    }
    for item in release.items("assets") {
        let Some(name) = item["name"].as_str() else {
            continue;
        };
        if !select(name) || !field(name) || name.contains(['/', '\\']) || name.starts_with('-') {
            continue;
        }
        let Some(url) = item["browser_download_url"]
            .as_str()
            .filter(|s| !s.is_empty() && field(s))
        else {
            continue;
        };
        return Some(Asset {
            arch: arch.into(),
            name: name.into(),
            url: url.into(),
            page,
            tag,
            hash: digest(item)?,
            size: item["size"].as_u64().unwrap_or_default(),
        });
    }
    None
}

pub(super) fn extended(release: &Value, arch: &str, ext: &str, compressed: bool) -> Option<Asset> {
    if arch.is_empty() || (!compressed && ext.is_empty()) {
        return None;
    }
    let suffix = if compressed {
        format!("linux-{arch}-compressed.tar.gz")
    } else {
        format!("_openwrt_{arch}.{ext}")
    };
    asset(release, arch, |name| {
        (compressed || name.starts_with("sing-box-extended_")) && name.ends_with(&suffix)
    })
}

pub(super) fn select(
    release: &Value,
    arches: &[String],
    ext: &str,
    prefix: Option<&str>,
) -> Option<Asset> {
    for arch in arches {
        let Some(found) = asset(release, arch, |name| {
            let exact = name.ends_with(&format!("_{arch}.{ext}"));
            match prefix {
                None => exact,
                Some(p) => {
                    (name.starts_with(&format!("{p}-")) || name.starts_with(&format!("{p}_")))
                        && (exact || name.ends_with(&format!("-{arch}.{ext}")))
                }
            }
        }) else {
            continue;
        };
        return Some(found);
    }
    None
}
pub(super) fn named(
    doc: &Value,
    release_prefix: &str,
    prefix: &str,
    ext: &str,
    arches: &[String],
) -> Option<Asset> {
    values(doc)
        .iter()
        .filter(|r| r["draft"] != true && r.s("name").starts_with(release_prefix))
        .find_map(|r| select(r, arches, ext, Some(prefix)))
}
pub(super) fn byedpi(doc: &Value, series: &str, ext: &str, arches: &[String]) -> Option<Asset> {
    for preferred in [true, false] {
        if preferred && series.is_empty() {
            continue;
        }
        for r in values(doc) {
            if r["draft"] == true || r["prerelease"] == true {
                continue;
            }
            if preferred && !r.s("name").contains(series) && !r.s("tag_name").contains(series) {
                continue;
            }
            if let Some(v) = select(r, arches, ext, Some("byedpi")) {
                return Some(v);
            }
        }
    }
    None
}

pub(super) fn check_row(
    name: &str,
    current: &str,
    latest: &str,
    status: &str,
) -> Option<(&'static str, String)> {
    Some(match status {
        "latest" => (
            "Latest version is installed",
            format!("{name} is up to date ({current})"),
        ),
        "outdated" => (
            "Update is available",
            format!("{name} update is available: {current} -> {latest}"),
        ),
        "dev" => (
            "Installed version is newer than release",
            format!(
                "{name} installed version is newer than upstream release: {current} -> {latest}"
            ),
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguish_missing_and_unusable_digests() {
        let hash = "b".repeat(64);
        let github = format!("sha256:{hash}");
        assert_eq!(digest(&json!({"digest":null})), Some(String::new()));
        assert_eq!(
            digest(&json!({"sha256":hash.to_uppercase(),"digest":github})),
            Some(hash.clone())
        );
        for bad in [
            json!({"sha256":"0".repeat(64),"digest":github}),
            json!({"digest":"sha256:broken"}),
            json!({"sha256":7}),
            json!({"sha256":hash,"digest":""}),
        ] {
            assert_eq!(digest(&bad), None);
        }
    }
}
