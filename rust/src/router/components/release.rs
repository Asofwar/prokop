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

pub(super) fn digest(asset: &Value) -> String {
    let direct = asset.s("sha256").to_ascii_lowercase();
    if check_hash(&direct) {
        return direct;
    }
    asset
        .s("digest")
        .to_ascii_lowercase()
        .strip_prefix("sha256:")
        .filter(|v| check_hash(v))
        .unwrap_or_default()
        .into()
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
            hash: digest(item),
            size: item["size"].as_u64().unwrap_or_default(),
        });
    }
    None
}

pub(super) fn plan(release: &Value, version: &str, ext: &str, i18n: bool) -> Option<Vec<Asset>> {
    if release["tag_name"] != version
        || !matches!(ext, "ipk" | "apk")
        || arch::stable(version).is_none()
    {
        return None;
    }
    let mut names = vec!["prokop", "luci-app-prokop"];
    if i18n {
        names.push("luci-i18n-prokop-ru");
    }
    names
        .into_iter()
        .map(|component| {
            let expected = format!("{component}_{version}.{ext}");
            asset(release, "", |name| name == expected)
        })
        .collect()
}

pub(super) fn plan_tsv(assets: &[Asset]) -> String {
    let mut columns = vec![assets[0].page.as_str()];
    for asset in assets {
        columns.extend([asset.name.as_str(), asset.url.as_str()]);
    }
    columns.resize(7, "");
    columns.join("\t")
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
