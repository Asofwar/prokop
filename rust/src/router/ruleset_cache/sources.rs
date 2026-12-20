use super::*;
const CDN: &str = "https://cdn.jsdelivr.net/gh/Greeg0ry/b4geoip-forkop@main/";
const RAW: &str = "https://raw.githubusercontent.com/Greeg0ry/b4geoip-forkop/main/";

pub(in crate::router) struct Sources(pub Value);

impl Sources {
    fn mirror_path<'a>(&self, url: &'a str) -> Option<&'a str> {
        [
            self.0["mirror"].as_str().unwrap_or(""),
            "https://mirror.infotechtg.ru",
            "http://mirror.infotechtg.ru",
            "https://mirror.51343.ru",
            "http://mirror.51343.ru",
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .find_map(|base| url.strip_prefix(base)?.strip_prefix("/forkop/lists/"))
    }
    pub(in crate::router) fn list_fallback(&self, url: &str, cdn: bool) -> Option<String> {
        for (tree, raw, js) in [
            ("b4geoip-forkop/", RAW, CDN),
            (
                "allow-domains/",
                "https://raw.githubusercontent.com/itdoginfo/allow-domains/main/",
                "https://cdn.jsdelivr.net/gh/itdoginfo/allow-domains@main/",
            ),
        ] {
            let (source, target) = if cdn { (raw, js) } else { (js, raw) };
            if let Some(tail) = url
                .strip_prefix(source)
                .or_else(|| self.mirror_path(url)?.strip_prefix(tree))
            {
                return Some(format!("{target}{tail}"));
            }
        }
        None
    }
    pub(super) fn fallbacks(&self, url: &str) -> Vec<String> {
        let mut urls = vec![];
        let mut add = |v: String| {
            if !v.is_empty() && !urls.contains(&v) {
                urls.push(v)
            }
        };
        let main = format!("{}/", self.0.s("SRS_FALLBACK_MAIN_URL"));
        if let Some(file) = url.strip_prefix(&format!("{}/", self.0.s("SRS_MAIN_URL"))) {
            add(format!("{main}{file}"));
        }
        if let Some(path) = self.mirror_path(url) {
            for (prefix, dest) in [
                ("b4geoip-forkop/", CDN),
                ("b4geoip-forkop/", RAW),
                (
                    "allow-domains/",
                    "https://cdn.jsdelivr.net/gh/itdoginfo/allow-domains@main/",
                ),
                (
                    "allow-domains/",
                    "https://raw.githubusercontent.com/itdoginfo/allow-domains/main/",
                ),
                ("rulesets/community/", &main),
                (
                    "rulesets/adlist.srs",
                    &self.0.s("SRS_FALLBACK_ADS_HAGEZI_PRO_URL"),
                ),
                (
                    "rulesets/supercell.srs",
                    &self.0.s("SRS_FALLBACK_SUPERCELL_URL"),
                ),
                ("rulesets/github.srs", &self.0.s("SRS_FALLBACK_GITHUB_URL")),
            ] {
                if let Some(file) = path.strip_prefix(prefix) {
                    add(format!("{dest}{file}"));
                }
            }
        } else if let Some(file) = url.strip_prefix(CDN) {
            add(format!("{RAW}{file}"));
        } else if let Some(file) = url.strip_prefix(RAW) {
            add(format!("{CDN}{file}"));
        }
        for list in ["ADS_HAGEZI_PRO", "SUPERCELL", "GITHUB"] {
            if self.0[format!("SRS_{list}_URL")] == url {
                add(self.0.s(&format!("SRS_FALLBACK_{list}_URL")));
            }
        }
        urls
    }
    pub(super) fn key(&self, url: &str) -> String {
        hash12(self.fallbacks(url).first().map_or(url, String::as_str))
    }
    pub(super) fn candidates(&self, url: &str) -> Vec<String> {
        let mut urls = Vec::new();
        let mirror = self.0.s("mirror");
        if let Some(file) = url.strip_prefix(RAW).filter(|_| !mirror.is_empty()) {
            urls.push(format!("{mirror}/forkop/lists/b4geoip-forkop/{file}"));
        }
        urls.push(url.to_owned());
        for candidate in self.fallbacks(url) {
            if !urls.contains(&candidate) {
                urls.push(candidate);
            }
        }
        urls
    }
}
