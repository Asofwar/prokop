use super::*;
use process::{Identity, Listener};
use std::time::{Duration, Instant};
const PORTS: [u16; 2] = [4590, 4591];
fn domain(s: &str) -> bool {
    if s.len() > 253 || !s.contains('.') || s.parse::<std::net::IpAddr>().is_ok() {
        return false;
    }
    if matches!(
        s.rsplit('.').next(),
        Some("local" | "lan" | "localhost" | "internal" | "home" | "arpa")
    ) {
        return false;
    }
    s.split('.').all(|label| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|v| v.is_ascii_lowercase() || v.is_ascii_digit() || v == b'-')
    })
}
fn verdict(direct: u8, proxy: u8) -> &'static str {
    if proxy != 0 {
        return "proxy_failed";
    }
    match direct {
        0 => "direct_works",
        7 | 28 | 35 | 52 | 56 => "candidate",
        6 => "dns_failed",
        _ => "inconclusive",
    }
}
fn candidates() -> Vec<String> {
    let log = output("logread", &["-l", "150"]);
    let mut names = Vec::new();
    for line in log.lines().filter(|l| {
        [
            "i/o timeout",
            "connection reset",
            "connect:",
            "TLS handshake",
            "context deadline",
        ]
        .iter()
        .any(|p| l.contains(p))
    }) {
        for word in line.split([' ', '\t', '"', '\'', '(', ')']) {
            let host = word
                .rsplit_once(':')
                .filter(|(_, p)| decimal(p).is_some())
                .map_or(word, |p| p.0)
                .to_ascii_lowercase();
            if domain(&host)
                && host.rsplit_once('.').is_some_and(|(_, zone)| {
                    zone.len() >= 2 && zone.bytes().all(|b| b.is_ascii_lowercase())
                })
                && !names.contains(&host)
            {
                names.push(host);
                if names.len() == 32 {
                    return names;
                }
            }
        }
    }
    names
}
fn owned(root: &Path, rows: &[Listener], pid: &str) -> bool {
    if !PORTS
        .iter()
        .all(|port| rows.iter().any(|l| l.port == *port))
    {
        return false;
    }
    let sockets = process::sockets(root, pid);
    rows.iter()
        .all(|l| l.loopback && sockets.contains(&l.inode))
}
fn probe(host: &str, port: u16) -> u8 {
    execute(
        command(
            "curl",
            &[
                "-q",
                "--silent",
                "--output",
                "/dev/null",
                "--noproxy",
                "",
                "--proxy",
                &format!("socks5h://127.0.0.1:{port}"),
                "--proto",
                "=https",
                "--connect-timeout",
                "3",
                "--max-time",
                "5",
                &format!("https://{host}/"),
            ],
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null()),
    )
}
fn record(file: &Path, host: &str, target: &str, direct: u8, proxy: u8, now: u64) -> Reply {
    let mut state = read_json(file);
    if !state.is_object() {
        state = json!({})
    }
    let old = &state[host];
    let verdict = verdict(direct, proxy);
    let mut count = u64::from(verdict == "candidate");
    if count != 0
        && old["target"] == target
        && old["verdict"] == verdict
        && old["checked_uptime"]
            .as_u64()
            .and_then(|n| now.checked_sub(n))
            .is_some_and(|age| (120..=1800).contains(&age))
    {
        count = old["count"].as_u64().unwrap_or(1).saturating_add(1)
    }
    let value = json!({"host":host,"target":target,"verdict":verdict,"direct_exit":direct,"proxy_exit":proxy,"count":count,"confirmed":count>=2,"checked_uptime":now});
    let map = state.as_object_mut().ok_or("result_write_failed")?;
    map.retain(|k, s| {
        k != host
            && s["checked_uptime"]
                .as_u64()
                .and_then(|v| now.checked_sub(v))
                .is_some_and(|age| age <= 1800)
    });
    while map.len() >= 64 {
        let Some(key) = map.keys().next().cloned() else {
            break;
        };
        map.shift_remove(&key);
    }
    map.insert(host.into(), value.clone());
    private_json(file, &state).map_err(|_| "result_write_failed")?;
    Ok(json!({"success":true,"recommendation":value}))
}
struct Child(std::process::Child);
impl Drop for Child {
    fn drop(&mut self) {
        if self.0.try_wait().is_ok_and(|s| s.is_some()) {
            return;
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn run_probe(router: &Router, dir: &Path, root: &Path, host: &str, target: &str) -> Reply {
    if !domain(host)
        || !(1..=100).contains(&target.len())
        || !target
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    {
        return Err("invalid_input");
    }
    cache::private_dir(dir).map_err(|_| "storage_unavailable")?;
    let _lock = lock::Guard::try_acquire(dir.join("lock")).ok_or("probe_busy")?;
    if !process::listeners(root, &PORTS)
        .map_err(|_| "probe_start_failed")?
        .is_empty()
    {
        return Err("probe_ports_unavailable");
    }
    let source = read_json(env_or("SB_CONFIG", "/etc/sing-box/config.json"));
    if !source.is_object() {
        return Err("runtime_config_unavailable");
    }
    let resolver = graph::resolver(&source, &router.settings().unwrap_or_default())
        .ok_or("invalid_bootstrap_resolver")?;
    let config = graph::config(&source, target, &resolver).ok_or("probe_config_failed")?;
    let file = |name: &str| Temp(dir.join(name).to_string_lossy().into_owned());
    let config_path = file("probe.json");
    let bin = env_or("SB_BIN", "/usr/bin/sing-box");
    private_json(&config_path.0, &config).map_err(|_| "probe_config_failed")?;
    if redirected(
        &mut command(&bin, &["check", "-c", &config_path.0]),
        &dir.join("check.log").to_string_lossy(),
    )
    .ok()
        != Some(0)
    {
        return Err("probe_config_unsupported");
    }
    let pidfile = file("probe.pid");
    let args = [bin.as_str(), "run", "-c", &config_path.0];
    let mut child = Child(
        command(&bin, &args[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "probe_start_failed")?,
    );
    let id = Identity::record(&pidfile.0, child.0.id()).map_err(|_| "probe_start_failed")?;
    let ready = || {
        id.matches(&bin, &args, true, true)
            && process::listeners(root, &PORTS).is_ok_and(|rows| owned(root, &rows, &id.pid))
    };
    let start = Instant::now();
    while !ready() {
        if start.elapsed() >= Duration::from_secs(3) || child.0.try_wait().ok().flatten().is_some()
        {
            return Err("probe_not_ready");
        }
        std::thread::sleep(Duration::from_millis(75));
    }
    let direct = probe(host, PORTS[0]);
    if !ready() {
        return Err("probe_not_ready");
    }
    let proxy = probe(host, PORTS[1]);
    if !ready() {
        return Err("probe_not_ready");
    }
    id.signal(&bin, &args, true, "-TERM");
    let stop = Instant::now();
    while stop.elapsed() < Duration::from_secs(2) && matches!(child.0.try_wait(), Ok(None)) {
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(child);
    record(
        &dir.join("results.json"),
        host,
        target,
        direct,
        proxy,
        uptime(),
    )
}
pub(in crate::router) fn smart(router: &Router, args: &[&str]) -> Result<u8> {
    let (mode, a, b, c) = (arg(args, 0), arg(args, 1), arg(args, 2), arg(args, 3));
    let dir = PathBuf::from(env_or(
        "PROKOP_SMART_DETECT_DIR",
        "/var/run/prokop/smart-detect",
    ));
    let root = PathBuf::from(env_or("PROKOP_SMART_DETECT_PROC", "/proc"));
    reply(match mode {
        "status" => {
            let values: Vec<_> = read_json(dir.join("results.json"))
                .as_object()
                .into_iter()
                .flat_map(|m| m.values())
                .cloned()
                .collect();
            Ok(json!({"success":true,"recommendations":values,"candidates":candidates()}))
        }
        "run" => run_probe(router, &dir, &root, &a.to_ascii_lowercase(), b),
        "fixture" => Ok(
            json!({"valid":domain(a),"verdict":verdict(b.parse().unwrap_or(0),c.parse().unwrap_or(0))}),
        ),
        "fixture-ports" => {
            let rows = process::listeners(&root, &PORTS);
            Ok(
                json!({"readable":rows.is_ok(),"free":rows.as_ref().is_ok_and(|r|r.is_empty()),"owned":rows.is_ok_and(|r|owned(&root,&r,a))}),
            )
        }
        "fixture-config" => graph::config(
            &read_json(a),
            b,
            &json!({"server":"77.88.8.8","server_port":53}),
        )
        .ok_or("missing_target"),
        "fixture-resolver" => Ok(json!({"resolver":graph::resolver(&read_json(a),&read_json(b))})),
        _ => Err("invalid_action"),
    })
}
