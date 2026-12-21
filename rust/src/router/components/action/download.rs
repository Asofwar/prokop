//! Bounded fetches. Poll the child we actually started, not a reusable PID
//! in a shell-created file. Never log repository URLs bearing credentials.
use super::*;

pub(super) fn watch(cmd: &mut Command, seconds: u64, mut tick: impl FnMut()) -> u8 {
    let Ok(mut child) = cmd.spawn() else {
        return 1;
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(code)) => return code.code().unwrap_or(1) as u8,
            Ok(None) if start.elapsed().as_secs() < seconds => {
                tick();
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return 124;
            }
        }
    }
}
pub(super) fn available(path: &str) -> Option<u64> {
    let df = output("df", &["-k", path]);
    decimal(df.lines().last()?.split_ascii_whitespace().nth(3)?)
}
fn memory() -> Option<u64> {
    let mem = read(env_or("PROKOP_MEMINFO_PATH", "/proc/meminfo"));
    ["MemAvailable:", "MemFree:"].iter().find_map(|key| {
        mem.lines()
            .find_map(|line| decimal(line.strip_prefix(key)?.split_ascii_whitespace().next()?))
    })
}
fn tmpfs(dir: &str) -> bool {
    read(env_or("PROKOP_MOUNTS_PATH", "/proc/mounts"))
        .lines()
        .filter_map(|l| {
            let mut fields = l.split_ascii_whitespace();
            let mount = fields.nth(1)?;
            let kind = fields.next()?;
            Path::new(dir)
                .starts_with(mount)
                .then_some((mount.len(), kind))
        })
        .max_by_key(|v| v.0)
        .is_some_and(|(_, v)| matches!(v, "tmpfs" | "ramfs"))
}
fn check_space(label: &str, free: Option<u64>, needed: u64) -> Outcome<()> {
    if let Some(free) = free.filter(|n| *n < needed) {
        return Err(format!(
            "Not enough free {label}: {free} KiB available where {needed} KiB is needed"
        ));
    }
    Ok(())
}
pub(super) fn install_space(label: &str, bytes: u64) -> Outcome<()> {
    check_space(
        &format!("space on the router's storage to install {label}"),
        available("/usr"),
        bytes / 1024 + 2048,
    )
}

pub(super) fn url(base: &str, value: &str) -> String {
    let base = base.trim_end_matches('/');
    if value.is_empty()
        || base.is_empty()
        || value.starts_with("http://")
        || value.starts_with("https://")
    {
        value.into()
    } else {
        format!("{base}/{}", value.trim_start_matches('/'))
    }
}

#[derive(Clone, Copy)]
struct Watch<'a> {
    name: &'a str,
    total: u64,
    index: usize,
    count: usize,
}

impl Action<'_> {
    pub(super) fn download_space(&self, label: &str, bytes: u64, factor: u64) -> Outcome<()> {
        if bytes == 0 {
            return Ok(());
        }
        let need = bytes.saturating_mul(factor) / 1024 + 1024;
        check_space(
            &format!("space in /tmp to download {label}"),
            available(&self.dir),
            need,
        )?;
        if tmpfs(&self.dir) {
            check_space(
                &format!("memory to download {label}"),
                memory(),
                need.saturating_add(number_env("PROKOP_COMPONENT_MEMORY_RESERVE_KIB", 16384)),
            )?;
        }
        Ok(())
    }
    pub(super) fn verified(&self, path: &str, expected: &str) -> bool {
        if expected.is_empty() {
            return true;
        }
        self.progress.enter("verify");
        sha256(path) == expected
    }
    fn proxy(&self) -> String {
        if !self.ok(STATE, &["sing-box-service-running"]) {
            return String::new();
        }
        self.router
            .text(RUNTIME, &["service-proxy-address", "components"], || {
                singbox::service::proxy_address(self.router, "components").unwrap_or_default()
            })
    }
    fn fetch(&self, url: &str, path: &str, proxy: &str, watching: Option<Watch<'_>>) -> bool {
        if !(url.starts_with("https://") || url.starts_with("http://")) || !release::field(url) {
            return false;
        }
        let deadline = if watching.is_some() {
            number_env("PROKOP_COMPONENT_DOWNLOAD_TIMEOUT", 600)
        } else {
            30
        };
        let timeout = deadline.to_string();
        let mut cmd = if which("curl").is_some() {
            let mut cmd = command(
                "curl",
                &[
                    "-q",
                    "--globoff",
                    "--connect-timeout",
                    "5",
                    "-m",
                    &timeout,
                    "-fsSL",
                    "--speed-time",
                    "30",
                    "--speed-limit",
                    "1024",
                ],
            );
            if let Some(v) = watching.filter(|v| v.total > 0) {
                cmd.arg("--max-filesize").arg(v.total.to_string());
            }
            if !proxy.is_empty() {
                cmd.arg("-x").arg(format!("http://{proxy}"));
            }
            cmd.args([url, "-o", path]);
            cmd
        } else {
            let mut cmd = command("wget", &["-T", &timeout, "-q", "-O", path, url]);
            if !proxy.is_empty() {
                for key in ["http_proxy", "https_proxy"] {
                    cmd.env(key, format!("http://{proxy}"));
                }
            }
            cmd
        };
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let timeout = deadline.saturating_add(number_env("PROKOP_DOWNLOAD_DEADLINE_SLACK", 30));
        let mut previous = 0;
        let mut update = || {
            if let Some(w) = watching.filter(|_| self.progress.active()) {
                let bytes = size(path);
                if bytes != previous {
                    self.progress
                        .download(w.name, bytes, w.total, w.index, w.count);
                    previous = bytes;
                }
            }
        };
        let ok = watch(&mut cmd, timeout, &mut update) == 0;
        update();
        ok
    }
    fn get(&self, url: &str, path: &str, watch: Option<Watch<'_>>) -> bool {
        let proxy = self.proxy();
        if !proxy.is_empty() {
            if self.fetch(url, path, &proxy, watch) {
                return true;
            }
            remove_file(path);
            warn("Request via the service proxy failed; retrying directly");
        }
        self.fetch(url, path, "", watch)
    }
    pub(super) fn http(&self, url: &str) -> String {
        let file = Temp(self.file("http"));
        if self.get(url, &file.0, None) {
            read(file.0.as_str())
        } else {
            String::new()
        }
    }
    pub(super) fn github(&self, repo: &str, query: &str) -> Option<Value> {
        let raw = self.http(&format!(
            "https://api.github.com/repos/{repo}/releases{query}"
        ));
        let value = serde_json::from_str(&raw).ok()?;
        release::ok(&value).then_some(value)
    }
    pub(super) fn mirror(&self) -> String {
        self.constants
            .s("PROKOP_MIRROR_BASE_URL")
            .trim_end_matches('/')
            .into()
    }
    pub(super) fn download(
        &self,
        url: &str,
        path: &str,
        name: &str,
        total: u64,
        index: usize,
        count: usize,
    ) -> bool {
        self.progress.enter("download");
        let watch = Watch {
            name,
            total,
            index,
            count,
        };
        for attempt in 1..=3 {
            info(&format!("Downloading {name} ({attempt}/3)"));
            self.progress.download(name, 0, total, index, count);
            if self.get(url, path, Some(watch)) && size(path) > 0 {
                return true;
            }
            remove_file(path);
            if attempt < 3 {
                warn(&format!("Retrying {name}"));
            }
        }
        false
    }
}
