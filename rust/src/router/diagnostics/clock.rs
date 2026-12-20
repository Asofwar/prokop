use super::*;
const RELEASE_FLOOR: u64 = 1790812800;
fn marker() -> Option<(u64, u64)> {
    let data = read(env_or("PROKOP_CLOCK_MARKER", "/var/run/prokop/time-synced"));
    let mut stratum = None;
    let mut at = None;
    for line in data.lines() {
        let Some((key, value)) = line.trim().split_once('=') else {
            continue;
        };
        if !value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        {
            continue;
        }
        match key {
            "at" => at = decimal(value).filter(|_| value.len() <= 12),
            "stratum" => stratum = decimal(value).filter(|&n| value.len() <= 2 && n <= 15),
            _ => (),
        }
    }
    Some((stratum?, at?))
}
fn clients() -> (bool, bool) {
    let mut found = false;
    for proc in fs::read_dir(env_or("PROKOP_CLOCK_PROC", "/proc"))
        .into_iter()
        .flatten()
        .flatten()
    {
        if !process::valid_pid(&proc.file_name().to_string_lossy()) {
            continue;
        }
        let argv = read(proc.path().join("cmdline"));
        let mut args = argv.split('\0');
        let name = process::base(args.next().unwrap_or_default());
        if !matches!(
            name,
            "ntpd" | "chronyd" | "openntpd" | "ntpclient" | "sntpd"
        ) {
            continue;
        }
        found = true;
        if name == "ntpd" {
            let mut previous = "";
            for arg in args {
                if previous == "-S" && !arg.is_empty() {
                    return (true, true);
                }
                previous = arg;
            }
        }
    }
    (found, false)
}
fn disabled() -> bool {
    let mut inside = false;
    for line in read(env_or("PROKOP_CLOCK_SYSTEM_CONFIG", "/etc/config/system")).lines() {
        let mut fields = line.split_whitespace();
        match (fields.next(), fields.next(), fields.next(), fields.next()) {
            (Some("config"), Some("timeserver"), Some("ntp" | "'ntp'"), None) => inside = true,
            (Some("config"), _, _, _) => inside = false,
            (Some("option"), Some("enabled"), Some("0" | "'0'"), None) if inside => return true,
            _ => (),
        }
    }
    false
}
pub(in crate::router) fn status() -> Value {
    if let Some((stratum, at)) = marker() {
        return json!({"state":"synced","source":"ntp_hotplug","stratum":stratum,"observed_at":at,"reason":"ntp_synced"});
    }
    let (state, source, reason) = if number_env("PROKOP_CLOCK_NOW", now().as_secs()) < RELEASE_FLOOR
    {
        ("unsynced", "release_date", "clock_before_release")
    } else {
        match clients() {
            (_, true) => ("unsynced", "ntpd", "ntp_not_confirmed"),
            (true, false) => ("unknown", "none", "ntp_client_unobserved"),
            _ => (
                "unknown",
                "none",
                if disabled() {
                    "ntp_disabled"
                } else {
                    "ntp_not_running"
                },
            ),
        }
    };
    json!({"state":state,"source":source,"stratum":null,"observed_at":null,"reason":reason})
}
pub(in crate::router) fn action(_: &Router, _: &[&str]) -> Result<u8> {
    println!("{}", json_text(&status()));
    Ok(0)
}
