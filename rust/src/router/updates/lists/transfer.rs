use super::*;
use ruleset_cache::Sources;
use std::{net::IpAddr, os::unix::fs::DirBuilderExt};

pub(super) struct Source {
    pub path: PathBuf,
    pub url: String,
    pub format: String,
}
pub(super) fn identity(url: &str, label: &str) -> String {
    let url = url.trim().split(['?', '#']).next().unwrap_or_default();
    let raw = url.split_once("://").map_or(url, |(_, v)| v);
    let (host, path) = raw.split_at(raw.find('/').unwrap_or(raw.len()));
    let host = host.rsplit('@').next().unwrap_or_default();
    let label = label.trim();
    if host.is_empty() || host.contains(char::is_whitespace) || raw.contains(char::is_control) {
        return if label.is_empty() {
            "configured remote source".to_owned()
        } else {
            format!("rule '{label}' remote source")
        };
    }
    if label.is_empty() {
        format!("{host}{path}")
    } else {
        format!("rule '{label}': {host}{path}")
    }
}
pub(super) struct Remote {
    pub sources: Sources,
    failures: u8,
}
const LIMIT: u8 = 6;
impl Remote {
    pub(super) fn new(router: &Router) -> Result<Self> {
        Ok(Self {
            sources: Sources(router.data("list-sources", json!({}))?),
            failures: 0,
        })
    }
    pub(super) fn builtin(&self, name: &str) -> Vec<String> {
        if !state::signature::community(name) {
            return Vec::new();
        }
        let github = env_or("GITHUB_RAW_URL", &self.sources.0.s("github"));
        let key = if name == "telegram" {
            "TELERAM".to_owned()
        } else {
            name.to_ascii_uppercase()
        };
        let mut urls = vec![env_or(
            &format!("SUBNETS_{key}"),
            &format!("{github}/Subnets/IPv4/{name}.lst"),
        )];
        if name != "roblox" {
            urls.push(env_or(
                &format!("SUBNETS_{key}6"),
                &format!("{github}/Subnets/IPv6/{name}.lst"),
            ));
        }
        urls
    }
    pub(super) fn probe(&self, proxy: &str) -> bool {
        if !proxy.is_empty() {
            log(
                "info",
                "DNS check skipped because list downloads use service proxy",
            );
            return true;
        }
        let servers: Vec<_> = self
            .sources
            .0
            .s("bootstrap")
            .split_whitespace()
            .filter_map(|s| generator::dns::host(s).parse::<IpAddr>().ok())
            .collect();
        let answers = |ip: Option<&IpAddr>| {
            let mut dig = Command::new("dig");
            if let Some(s) = ip {
                dig.arg(format!("@{s}"));
            }
            capture(dig.args(["+short", "openwrt.org", "A", "+timeout=3", "+tries=1"])).is_some_and(
                |out| {
                    out.lines()
                        .any(|s| s.trim().parse::<std::net::Ipv4Addr>().is_ok())
                },
            )
        };
        for attempt in 1..=10 {
            if answers(None) {
                log("info", "DNS check passed");
                return true;
            }
            if matches!(attempt, 1 | 10) && servers.iter().any(|s| answers(Some(s))) {
                log("warn","System DNS is unavailable; continuing list update with reachable Bootstrap DNS");
                return true;
            }
            log("info", &format!("DNS is unavailable [{attempt}/10]"));
            if attempt < 10 {
                quiet("sleep", &["3"]);
            }
        }
        log("error","DNS check failed after 10 attempts; skipping remote lists update until the next attempt");
        false
    }
    fn once(&self, url: &str, path: &Path, proxy: &str) -> bool {
        let attempt = |resolved: Option<&str>| {
            let Some(mut curl) = cache::limited_curl(path) else {
                log(
                    "warn",
                    &format!(
                        "Not enough temporary storage to download {} safely",
                        identity(url, "")
                    ),
                );
                return 1;
            };
            curl.args([
                "-f",
                "-sS",
                "--location",
                "--max-time",
                "120",
                "--connect-timeout",
                "20",
                "--speed-time",
                "15",
                "--speed-limit",
                "1",
                "-o",
            ])
            .arg(path);
            if !proxy.is_empty() {
                curl.args(["-x", &format!("http://{proxy}")]);
            }
            if let Some(ip) = resolved {
                curl.args(["--resolve", ip]);
            }
            let rc = execute(
                curl.args(["--globoff", "--proto", "=http,https", "--", url])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null()),
            );
            if rc != 0 {
                remove_file(path);
            }
            rc
        };
        match attempt(None) {
            0 => true,
            6 if proxy.is_empty() => cache::resolve(
                url,
                &self.sources.0.s("bootstrap"),
                cache::AnswerOrder::PreferV4,
            )
            .is_some_and(|ip| {
                log("info", "Retrying remote list download with Bootstrap DNS");
                attempt(Some(&ip)) == 0
            }),
            _ => false,
        }
    }
    fn try_source(&mut self, url: &str, path: &Path, proxy: &str, mirror: bool) -> bool {
        for attempt in 1..=3 {
            if self.once(url, path, proxy) {
                if mirror {
                    self.failures = 0;
                }
                return true;
            }
            log(
                "warn",
                &format!(
                    "Attempt {attempt}/3 to download {} failed",
                    identity(url, "")
                ),
            );
            if mirror {
                self.failures += 1;
                if self.failures >= LIMIT {
                    log("warn",&format!("Mirror source failed {LIMIT} consecutive times; using jsDelivr for remaining allow-domains lists in this update"));
                    break;
                }
            }
            if attempt < 3 {
                quiet("sleep", &["2"]);
            }
        }
        false
    }
    pub(super) fn download(&mut self, url: &str, path: &Path, proxy: &str) -> bool {
        let mirror = self.sources.0.s("mirror");
        let watched =
            !mirror.is_empty() && url.starts_with(&format!("{mirror}/forkop/lists/allow-domains/"));
        let skip = watched && self.failures >= LIMIT;
        if !skip && self.try_source(url, path, proxy, watched) {
            return true;
        }
        let mut logged = false;
        for cdn in [true, false] {
            if let Some(next) = self.sources.list_fallback(url, cdn) {
                if !logged {
                    let (level, label) = if skip {
                        ("info", "Mirror source")
                    } else {
                        ("warn", "Primary rule-set source")
                    };
                    log(
                        level,
                        &format!(
                            "{label} {} is unavailable; trying fallback sources",
                            identity(url, "")
                        ),
                    );
                    logged = true;
                }
                if self.try_source(&next, path, proxy, false) {
                    return true;
                }
            }
        }
        false
    }
}

const PREFIX: &str = "prokop-list-staging.";
fn tmp() -> PathBuf {
    env_or("TMPDIR", "/tmp").into()
}
pub(super) fn cleanup(mut wait: u8) {
    let Ok(entries) = fs::read_dir(tmp()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some((pid, ticks)) = name
            .to_str()
            .and_then(|s| s.strip_prefix(PREFIX))
            .and_then(|s| s.split_once('.'))
        else {
            continue;
        };
        if !process::valid_pid(pid) || decimal(ticks).is_none() {
            continue;
        }
        let id = process::Identity {
            pid: pid.to_owned(),
            ticks: ticks.to_owned(),
        };
        let running = || {
            id.matches("ucode", &["ucode"], false, true)
                || env::current_exe()
                    .ok()
                    .and_then(|p| p.into_os_string().into_string().ok())
                    .is_some_and(|exe| id.matches(&exe, &[&exe, "router-v1", MODULE], false, true))
        };
        while wait > 0 && running() {
            quiet("sleep", &["1"]);
            wait -= 1;
        }
        if !running() {
            remove_tree(entry.path());
        }
    }
}
pub(super) struct Downloads {
    staging: PathBuf,
    pub files: Vec<Source>,
}
impl Drop for Downloads {
    fn drop(&mut self) {
        remove_tree(&self.staging);
    }
}
pub(super) fn remote(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}
pub(super) fn format(url: &str) -> &'static str {
    match extension(url).as_str() {
        "json" => "json",
        "srs" => "srs",
        _ => "plain",
    }
}
impl Remote {
    fn entries(&self, sections: &[Value]) -> Vec<(String, &'static str)> {
        let mut entries = Vec::new();
        let mut urls = std::collections::HashSet::new();
        let mut add = |url: String, kind| {
            if !url.is_empty() && urls.insert(url.clone()) {
                entries.push((url, kind));
            }
        };
        for s in sections.iter().filter(|s| s.flag("enabled", true)) {
            let data = &s["__inputs"];
            for service in data.list("community") {
                for url in self.builtin(&service) {
                    add(url, "plain");
                }
            }
            for url in refs(s, "domain_ip_lists").into_iter().filter(|s| remote(s)) {
                add(url, "plain");
            }
            for url in refs(s, "remote_domain_lists")
                .into_iter()
                .filter(|s| format(s) == "plain")
            {
                add(url, "plain");
            }
            for url in refs(s, "remote_subnet_lists") {
                let kind = format(&url);
                add(url, kind);
            }
            for url in data.list("subnets").into_iter().filter(|s| remote(s)) {
                let kind = if format(&url) == "json" {
                    "json"
                } else {
                    "srs"
                };
                add(url, kind);
            }
        }
        entries
    }
    pub(super) fn fetch(
        &mut self,
        router: &Router,
        sections: &[Value],
        proxy: &str,
        prepare: bool,
        failed_sources: &mut Vec<String>,
    ) -> Result<Downloads> {
        let pid = my_pid();
        let ticks = process::ticks(&pid).ok_or_else(failed)?;
        let staging = tmp().join(format!("{PREFIX}{pid}.{ticks}"));
        fs::DirBuilder::new().mode(0o700).create(&staging)?;
        let mut downloads = Downloads {
            staging,
            files: Vec::new(),
        };
        let mut retry = !prepare && !proxy.is_empty();
        for (url, kind) in self.entries(sections) {
            let path = downloads
                .staging
                .join(format!("source-{}", downloads.files.len() + 1));
            let mut ok = self.download(&url, &path, proxy);
            let label = identity(&url, "");
            if !ok && retry {
                retry = false;
                log("warn",&format!("List source {label} failed through the service proxy; retrying it once the runtime lock is free"));
                let released = Held::acquire(router, &reload_dir(), Some(300)).is_some();
                ok = released && self.download(&url, &path, proxy);
            }
            if !ok || !generation::valid(&path, kind) {
                log(
                    "error",
                    &format!(
                        "Failed to preflight list source {label}; keeping the active generation"
                    ),
                );
                failed_sources.push(format!("list source {label}"));
                return Err(failed());
            }
            downloads.files.push(Source {
                path,
                url,
                format: kind.to_owned(),
            });
        }
        Ok(downloads)
    }
}
