//! Keep other crontab entries in their original order and never replace
//! another writer's changes while recovering from a truncated install.
use super::*;
use state::signature::{interval, list_source, update};

#[derive(Default)]
struct Plan {
    status: u8,
    rows: Vec<String>,
}
pub(super) fn automatic(v: &str) -> Option<u64> {
    update_seconds(v).map(|n| n.max(3600))
}
pub(super) fn due(value: Option<bool>) -> u8 {
    match value {
        Some(true) => 0,
        Some(false) => 1,
        None => 2,
    }
}

struct Offset {
    minute: u64,
    hour: u64,
}
impl Offset {
    fn load() -> Self {
        let seed = read(env_or(
            "PROKOP_CRON_SEED_FILE",
            "/sys/class/net/br-lan/address",
        ));
        let seed = seed.trim();
        let n = if seed.is_empty() {
            0
        } else {
            seed.bytes()
                .fold(5381u64, |n, v| (n * 33 + u64::from(v)) % 2147483647)
        };
        Self {
            minute: n % 60,
            hour: n / 60 % 24,
        }
    }
    fn schedule(&self, seconds: u64) -> String {
        let (m, h) = (self.minute, self.hour);
        if seconds <= 60 {
            "* * * * *".into()
        } else if seconds.is_multiple_of(86400) {
            format!("{m} {h} * * *")
        } else if seconds.is_multiple_of(3600) && seconds / 3600 < 24 {
            if seconds == 3600 {
                format!("{m} * * * *")
            } else {
                format!("{m} */{} * * *", seconds / 3600)
            }
        } else if seconds >= 3600 {
            let minutes = seconds / 60;
            let step = (5..=60)
                .rev()
                .find(|s| minutes.is_multiple_of(*s) && 60u64.is_multiple_of(*s))
                .unwrap_or(5);
            if step == 60 {
                "0 * * * *".into()
            } else {
                format!("*/{step} * * * *")
            }
        } else if seconds.is_multiple_of(60) {
            format!("*/{} * * * *", seconds / 60)
        } else {
            "* * * * *".into()
        }
    }
}
fn filter(text: &str, markers: &[&str]) -> String {
    let mut filtered = String::new();
    for line in text.split_terminator('\n') {
        if markers.iter().all(|m| m.is_empty() || !line.contains(m)) {
            filtered.push_str(line);
            filtered.push('\n');
        }
    }
    filtered
}
impl Plan {
    fn build(data: &Value, args: &[&str]) -> Self {
        let offset = Offset::load();
        let mut plan = Self::default();
        let bin = arg(args, 0);
        let line = |n, cmd, i| format!("{} {bin} {cmd} {}", offset.schedule(n), arg(args, i));
        let settings = &data["settings"];
        if data.items("sections").iter().any(|s| list_source(s, false)) {
            let value = update(settings, false);
            plan.rows.push(if value.is_empty() {
                "list-disabled".to_string()
            } else if let Some(n) = automatic(&value) {
                format!("list\t{}", line(n, "list_update_if_due", 1))
            } else {
                plan.status = 1;
                format!("list-error\t{value}")
            });
        }
        let mut min = 0;
        let mut configured = false;
        for section in data
            .items("sections")
            .iter()
            .filter(|s| subscriptions::subscription(s))
        {
            let value = interval(section, true);
            if value.is_empty() {
                continue;
            }
            configured = true;
            if let Some(seconds) = update_seconds(&value) {
                if min == 0 || seconds < min {
                    min = seconds;
                }
            } else {
                plan.rows.push(format!(
                    "subscription-error\t{}\t{value}",
                    section.s(".name")
                ));
            }
        }
        if configured {
            if min == 0 {
                plan.status = 1;
            } else {
                plan.rows.push(format!(
                    "subscription\t{}",
                    line(min, "subscription_update_if_due", 2)
                ));
            }
        }
        let component = update(settings, true);
        if !component.is_empty() {
            plan.rows.push(if let Some(n) = automatic(&component) {
                format!("component\t{}", line(n, "component_updates_if_due", 3))
            } else {
                plan.status = 1;
                format!("component-error\t{component}")
            });
        }
        plan
    }
    fn apply(&self, current: &str, markers: &[&str]) -> (String, Vec<Value>) {
        let mut table = filter(current, markers);
        let mut events = vec![json!({"level":"info","message":"The cron job removed"})];
        for row in &self.rows {
            let (kind, rest) = row.split_once('\t').unwrap_or((row, ""));
            let msg = match kind {
                "list" | "subscription" | "component" => {
                    if self.status == 0 {
                        table.push_str(rest);
                        table.push('\n');
                    }
                    let prefix = match kind {
                        "subscription" => "subscription ",
                        "component" => "component update check ",
                        _ => "",
                    };
                    format!("The {prefix}cron job has been created: {rest}")
                }
                "list-disabled" => "Remote list auto-update is disabled".into(),
                "list-error" => format!("Invalid update_interval value: {rest}"),
                "component-error" => {
                    format!("Invalid component_update_check_interval value: {rest}")
                }
                _ => {
                    let (name, time) = rest.split_once('\t').unwrap_or((rest, ""));
                    format!("Invalid subscription_update_interval value for rule '{name}': {time}")
                }
            };
            events.push(
                json!({"level":if kind.ends_with("-error"){"error"}else{"info"},"message":msg}),
            );
        }
        (table, events)
    }
}
fn crontab(path: &str) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(_) => {
            log(
                "error",
                &format!("Could not read {path}; the scheduled jobs were left unchanged"),
            );
            Err(failed())
        }
    }
}
fn install(path: &str, old: &str, new: &str) -> Result<()> {
    if old == new {
        return Ok(());
    }
    let tmp = Temp::new()?;
    let stage = |text: &str| {
        fs::write(&tmp.0, text).is_ok() && fs::read_to_string(&tmp.0).is_ok_and(|s| s == text)
    };
    if !stage(new) {
        log(
            "error",
            &format!(
                "Could not stage the new crontab in {}; the scheduled jobs were left unchanged",
                tmp.0
            ),
        );
        return Err(failed());
    }
    let concurrent=format!("Could not write {path}: another writer changed it meanwhile; its scheduled jobs were left as that writer saved them");
    if crontab(path)? != old {
        log("error", &concurrent);
        return Err(failed());
    }
    require(quiet("crontab", &[&tmp.0]))?;
    let written = fs::read_to_string(path).ok();
    if written.as_deref() == Some(new) {
        return Ok(());
    }
    if written.as_deref().unwrap_or_default() == old {
        log(
            "error",
            &format!("Could not write {path} (is the overlay full?); it was left unchanged"),
        );
    } else if written.as_ref().is_some_and(|text| new.starts_with(text)) {
        let restored = stage(old)
            && fs::read_to_string(path).ok() == written
            && quiet("crontab", &[&tmp.0])
            && fs::read_to_string(path).is_ok_and(|s| s == old);
        let msg = if restored {
            "the previous scheduled jobs were put back"
        } else {
            "the scheduled jobs may be incomplete"
        };
        log("error", &format!("Could not write {path}; {msg}"));
    } else {
        log("error", &concurrent);
    }
    Err(failed())
}
fn start(table: &str, markers: &[&str]) {
    if !markers
        .iter()
        .copied()
        .chain(["# prokop-autotune", "# prokop-notify"])
        .any(|m| !m.is_empty() && table.contains(m))
    {
        return;
    }
    let init = env_or("PROKOP_CRON_INIT", "/etc/init.d/cron");
    if !read(&init)
        .chars()
        .take(256)
        .collect::<String>()
        .contains("/etc/rc.common")
    {
        return;
    }
    if fs::read_dir(env_or("PROKOP_CROND_PROC_DIR", "/proc"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|p| {
            process::valid_pid(&p.file_name().to_string_lossy())
                && head(p.path().join("comm")) == "crond"
        })
    {
        return;
    }
    if !quiet(&init, &["enabled"]) {
        log(
            "warn",
            "The cron service is disabled: Prokop's scheduled updates do not run",
        );
    } else if !quiet(&init, &["running"]) {
        if quiet(&init, &["start"]) {
            log(
                "info",
                "Started the cron service for Prokop's scheduled updates",
            );
        } else {
            log(
                "warn",
                "Could not start the cron service: Prokop's scheduled updates do not run",
            );
        }
    }
}

pub(super) fn action(router: &Router, mode: &str, args: &[&str]) -> Result<u8> {
    let a = |i| arg(args, i);
    let fixture = mode.ends_with("-fixture");
    let parameters = args.get(usize::from(fixture)..).unwrap_or_default();
    let load = || snapshot(router, if fixture { a(0) } else { "" });
    match mode.trim_end_matches("-fixture") {
        "update-is-due" => return Ok(due(due_at(decimal(a(0)), decimal(a(1)), decimal(a(2))))),
        "duration-to-seconds" => println!("{}", update_seconds(a(0)).ok_or_else(failed)?),
        "due-check-cron-schedule" => println!(
            "{}",
            Offset::load().schedule(decimal(a(0)).unwrap_or_default())
        ),
        "list-update-cron-job" | "subscription-update-cron-job" => {
            let (seconds, cmd) = if mode.starts_with("list-") {
                (automatic(a(0)), "list_update_if_due")
            } else {
                (
                    decimal(a(0)).filter(|n| *n > 0),
                    "subscription_update_if_due",
                )
            };
            println!(
                "{} {} {cmd} {}",
                Offset::load().schedule(seconds.ok_or_else(failed)?),
                a(1),
                a(2)
            );
        }
        "subscription-update-interval-plan" => {
            let mut min = 0;
            for line in input().split('\n') {
                let Some((name, value)) = line.split_once('\t').filter(|(_, v)| !v.is_empty())
                else {
                    continue;
                };
                if let Some(n) = update_seconds(value) {
                    if min == 0 || n < min {
                        min = n;
                    }
                } else {
                    println!("error\t{name}\t{value}");
                }
            }
            println!("min\t{min}");
        }
        "filter-cron-markers" => print!("{}", filter(&input(), args)),
        "cron-refresh-plan" => {
            let plan = Plan::build(&load()?, parameters);
            for line in plan.rows {
                println!("{line}");
            }
            return Ok(plan.status);
        }
        "refresh-cron" | "refresh-cron-from-uci" | "remove-cron-jobs" => {
            let remove = mode == "remove-cron-jobs";
            let params = parameters.get(usize::from(fixture)..).unwrap_or_default();
            let plan = if remove {
                Plan::default()
            } else {
                let data = load()?;
                if !fixture && update(&data["settings"], true).is_empty() {
                    checks::clear();
                }
                Plan::build(&data, params)
            };
            let markers = params.get(usize::from(!remove)..).unwrap_or_default();
            let path = env_or("PROKOP_CRONTAB_FILE", "/etc/crontabs/root");
            let old = if fixture { read(a(1)) } else { crontab(&path)? };
            let (text, events) = plan.apply(&old, markers);
            if fixture {
                show(&json!({"crontab":text,"logs":events}));
                return Ok(plan.status);
            }
            install(&path, &old, &text)?;
            for event in events {
                log(&event.s("level"), &event.s("message"));
            }
            if !remove {
                start(&text, markers);
            }
            return Ok(if plan.status == 0 { 0 } else { 2 });
        }
        "list-update-due-status" | "subscription-update-section-due-status" => {
            let data = load()?;
            let (value, is_list) = if mode.starts_with("list-") {
                (update(&data["settings"], false), true)
            } else {
                let section = data
                    .items("sections")
                    .iter()
                    .find(|s| s[".name"] == arg(parameters, 0))
                    .unwrap_or(&Value::Null);
                (interval(section, true), false)
            };
            if value.is_empty() {
                return Ok(1);
            }
            let seconds = if is_list {
                automatic(&value)
            } else {
                update_seconds(&value)
            };
            if seconds.is_none() {
                println!("error\t{value}");
                return Ok(2);
            }
            let pos = usize::from(!is_list);
            return Ok(due(due_at(
                decimal(arg(parameters, pos + 1)),
                decimal(&head(arg(parameters, pos))),
                seconds,
            )));
        }
        _ => return Err(invalid("Usage: components/updates.uc <operation> ...")),
    }
    Ok(0)
}
