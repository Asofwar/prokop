//! Published paths are part of the mirror protocol. New clients must
//! recognize old links and keep the same cache keys when a mirror changes.
pub(in crate::router) const OBSOLETE: [&str; 2] = [
    "etc/apk/repositories.d/forkop.list",
    "etc/apk/keys/forkop-mirror.pem",
];

pub(in crate::router) const BACKUP: &str = ".pre-forkop-mirror";
pub(in crate::router) const PLATFORMS: &str = "/openwrt/forkop-platforms.tsv";
pub(in crate::router) const EXTENDED: &str = "/forkop/sing-box-extended/latest.json";
const LISTS: &str = "/forkop/lists/";
pub(in crate::router) const GEO: &str = "b4geoip-forkop/";
pub(in crate::router) const CDN: &str = "https://cdn.jsdelivr.net/gh/Greeg0ry/b4geoip-forkop@main/";
pub(in crate::router) const RAW: &str =
    "https://raw.githubusercontent.com/Greeg0ry/b4geoip-forkop/main/";

pub(in crate::router) fn list(base: &str, path: &str) -> String {
    format!(
        "{}{LISTS}{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

pub(in crate::router) fn relative<'a>(base: &str, url: &'a str) -> Option<&'a str> {
    let base = base.trim_end_matches('/');
    if base.is_empty() {
        return None;
    }
    url.strip_prefix(base)?.strip_prefix(LISTS)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_mirror_path() {
        let base = "https://mirror.test/root";
        let url = list("https://mirror.test/root/", "/allow-domains/example");
        assert_eq!(
            url,
            "https://mirror.test/root/forkop/lists/allow-domains/example"
        );
        assert_eq!(relative(base, &url), Some("allow-domains/example"));
        assert_eq!(relative("https://mirror.test/roo", &url), None);
        assert_eq!(relative("", &url), None);
    }
}
