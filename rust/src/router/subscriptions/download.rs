//! Only file paths and transport options go into curl's argv. Request
//! credentials live in one 0600 file next to the response, including on
//! the DNS retry. Never share metadata between two profiles of one URL.
use super::*;
use storage::Identity;

fn version(value: &str) -> bool {
    value.split('.').count() == 3 && value.split('.').all(|v| decimal(v).is_some())
}
fn previous(agent: &str) -> bool {
    agent.strip_prefix("Happ/").is_some_and(version)
        || agent.strip_prefix("sing-box/").is_some_and(|v| {
            v.starts_with(|c: char| c.is_ascii_alphanumeric())
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
        })
}
fn optional<'a>(value: &'a str, default: impl FnOnce() -> &'a str) -> &'a str {
    if value.is_empty() {
        default()
    } else {
        value
    }
}
fn copy(source: &Path, target: &Path) -> bool {
    nonempty(source)
        && fs::read(source)
            .and_then(|v| replace(target, &v, 0o600))
            .is_ok()
}
pub(super) fn limit() -> u64 {
    number_env("PROKOP_SUBSCRIPTION_MAX_BYTES", 16777216)
}
pub(super) struct Client {
    happ: String,
    bootstrap: String,
    model: OnceCell<String>,
    kernel: OnceCell<String>,
    hwid: OnceCell<String>,
    agent: OnceCell<String>,
    prefetched: OnceCell<Value>,
    /// The wait a provider asked for in the latest 429, in seconds.
    pub retry: std::cell::Cell<u64>,
}
impl Client {
    pub fn new(config: &Value) -> Self {
        let current = config.s("version");
        let current = if version(&current) { &current } else { "2.8.0" };
        Self {
            happ: format!("Happ/{current}"),
            bootstrap: config["settings"].s("bootstrap_dns_server"),
            model: OnceCell::new(),
            kernel: OnceCell::new(),
            hwid: OnceCell::new(),
            agent: OnceCell::new(),
            prefetched: OnceCell::new(),
            retry: Default::default(),
        }
    }
    fn device(&self) -> &str {
        self.model.get_or_init(|| {
            let model = read("/tmp/sysinfo/model");
            optional(model.trim(), || "OpenWrt Router").to_owned()
        })
    }
    pub fn hwid(&self) -> &str {
        self.hwid.get_or_init(|| {
            let mac = ["eth0", "br-lan"]
                .iter()
                .map(|iface| head(format!("/sys/class/net/{iface}/address")))
                .find(|m| !m.is_empty())
                .unwrap_or_default();
            let Ok(hash) = digest("md5sum", &format!("{mac}-{}", self.device()), 32) else {
                return String::new();
            };
            format!(
                "{}-{}-{}-{}",
                &hash[..4],
                &hash[4..8],
                &hash[8..12],
                &hash[12..16]
            )
        })
    }
    pub fn agent(&self) -> &str {
        self.agent.get_or_init(|| {
            if head(env_or(
                "SB_VARIANT_STATE_FILE",
                "/etc/prokop/sing-box-variant",
            )) == "extended-compressed"
            {
                let value = head(env_or(
                    "SB_VERSION_STATE_FILE",
                    "/etc/prokop/sing-box-version",
                ));
                if !value.is_empty() {
                    return format!("sing-box/{value}");
                }
            }
            let result = output("sing-box", &["version"]);
            let value = result
                .lines()
                .next()
                .and_then(|s| s.split_whitespace().next_back())
                .unwrap_or("unknown");
            format!("sing-box/{value}")
        })
    }
    pub fn supported(&self, agent: &str, default: &str) -> bool {
        !agent.is_empty() && (agent == default || agent == self.happ || agent == "Happ/2.8.0")
    }
    pub fn matches(&self, configured: &str, cached: &str, default: &str) -> bool {
        if configured.is_empty() {
            self.supported(cached, default) || previous(cached)
        } else {
            configured == cached
        }
    }
    pub fn candidates(&self, custom: &str, preferred: &str, default: &str) -> Vec<String> {
        if !custom.is_empty() {
            return vec![custom.into()];
        }
        let mut profiles = vec![self.happ.clone()];
        for agent in [preferred, default] {
            if self.supported(agent, default) && !profiles.iter().any(|p| p == agent) {
                profiles.push(agent.into());
            }
        }
        profiles
    }
    pub fn requests(&self, profile: &Profile, preferred: &str) -> Vec<Identity> {
        let expected = &profile.expected;
        self.candidates(&expected.agent, preferred, self.agent())
            .into_iter()
            .map(|agent| {
                Identity::new(
                    &expected.url,
                    &agent,
                    optional(&expected.hwid, || self.hwid()),
                    &expected.hash,
                )
            })
            .collect()
    }
    fn config(&self, id: &Identity, headers: &[String]) -> String {
        let mut config = format!("url = {}\n", cache::curl_quote(&id.url));
        let agent = optional(&id.agent, || self.agent());
        let hwid = optional(&id.hwid, || self.hwid());
        let kernel = self
            .kernel
            .get_or_init(|| output("uname", &["-r"]).trim().to_owned());
        for header in [
            format!("User-Agent: {agent}"),
            format!("X-HWID: {hwid}"),
            "X-Device-OS: OpenWrt Linux".to_string(),
            format!("X-Device-Model: {}", self.device()),
            format!("X-Ver-OS: {kernel}"),
            "Accept-Language: ru-RU,en,*".to_string(),
            "X-Device-Locale: EN".to_string(),
        ]
        .iter()
        .chain(headers)
        {
            config.push_str(&format!("header = {}\n", cache::curl_quote(header)));
        }
        config
    }
    fn prefetch(&self, id: &Identity, proxy: &str, path: &Path, headers: &Path) -> Option<u8> {
        let dir = PathBuf::from(env_or("PROKOP_SUBSCRIPTION_PREFETCH_DIR", ""));
        if dir.as_os_str().is_empty() {
            return None;
        }
        let index = self
            .prefetched
            .get_or_init(|| read_json(dir.join("index.json")));
        for entry in values(index) {
            if entry["url"] != id.url
                || entry["proxy"] != proxy
                || entry["user_agent"] != id.agent
                || entry["hwid"] != id.hwid
                || entry["request_headers"] != id.hash
            {
                continue;
            }
            let status = u8::try_from(entry["status"].as_u64()?).ok()?;
            if status != 0 {
                return (proxy.is_empty() || status == pause::LIMITED).then_some(status);
            }
            let body = entry.s("body");
            if !safe(&body) || !copy(&dir.join(body), path) {
                return None;
            }
            if !headers.as_os_str().is_empty() {
                let name = entry.s("headers");
                if !safe(&name) || !copy(&dir.join(name), headers) {
                    remove_file(headers);
                }
            }
            return Some(0);
        }
        None
    }
    pub fn fetch(
        &self,
        id: &Identity,
        proxy: &str,
        extra: &[String],
        path: &Path,
        headers: &Path,
    ) -> u8 {
        if let Some(status) = self.prefetch(id, proxy, path, headers) {
            return status;
        }
        let suffix = format!(".part.{}", stamp());
        let body = Temp(format!("{}{suffix}", path.display()));
        let head = Temp(format!(
            "{}{suffix}",
            if headers.as_os_str().is_empty() {
                body.0.as_str()
            } else {
                headers.to_str().unwrap_or_default()
            }
        ));
        let config = Temp(format!("{}.curl", body.0));
        if replace(
            Path::new(&config.0),
            self.config(id, extra).as_bytes(),
            0o600,
        )
        .is_err()
        {
            return 1;
        }
        let with_headers = !headers.as_os_str().is_empty();
        let download = |resolve: Option<&str>| {
            let mut curl = command(
                "curl",
                &[
                    "-f",
                    "-sS",
                    "--globoff",
                    "--connect-timeout",
                    "15",
                    "--speed-time",
                    "15",
                    "--speed-limit",
                    "1",
                    "--max-time",
                    &number_env("PROKOP_SUBSCRIPTION_MAX_TIME", 120).to_string(),
                    "--max-filesize",
                    &limit().to_string(),
                    "-L",
                    "--proto-redir",
                    "=https",
                    "--max-redirs",
                    "5",
                ],
            );
            if !proxy.is_empty() {
                curl.args(["-x", &format!("http://{proxy}"), "--noproxy", ""]);
            }
            if with_headers {
                curl.args(["-D", &head.0]);
            }
            if let Some(addr) = resolve {
                curl.args(["--resolve", addr]);
            }
            for file in [&body.0, &head.0]
                .into_iter()
                .take(if with_headers { 2 } else { 1 })
            {
                if replace(Path::new(file), &[], 0o600).is_err() {
                    return 1;
                }
            }
            let status = execute(
                curl.args(["-o", &body.0, "-K", &config.0])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null()),
            );
            if status == 0 && fs::metadata(&body.0).is_ok_and(|m| m.len() > limit()) {
                log(
                    "warn",
                    &format!(
                        "Subscription response is larger than {} bytes; ignored",
                        limit()
                    ),
                );
                return 63;
            }
            status
        };
        for attempt in 0..3 {
            let mut status = download(None);
            if status == 6 && proxy.is_empty() {
                if let Some(answer) =
                    cache::resolve(&id.url, &self.bootstrap, cache::AnswerOrder::First)
                {
                    log(
                        "info",
                        "Downloading subscription using bootstrap-resolved address",
                    );
                    status = download(Some(&answer));
                }
            }
            if status == 0 && nonempty(Path::new(&body.0)) {
                if fs::rename(&body.0, path).is_err() {
                    return 1;
                }
                if with_headers
                    && (!nonempty(Path::new(&head.0)) || fs::rename(&head.0, headers).is_err())
                {
                    remove_file(headers);
                }
                return 0;
            }
            if matches!(status, 5 | 6) {
                return 6;
            }
            // curl -f reports every HTTP error as 22.
            if let Some(wait) = (status == 22)
                .then(|| pause::delay(&read(&head.0)))
                .flatten()
            {
                self.retry.set(wait);
                return pause::LIMITED;
            }
            if status == 63 {
                break;
            }
            if attempt < 2 {
                sleep_seconds(2);
            }
        }
        1
    }
}
