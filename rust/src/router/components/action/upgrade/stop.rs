use super::*;
use std::collections::BTreeMap;
type Processes = BTreeMap<String, String>;

fn owned(snapshot: &Processes) -> bool {
    let doc = serde_json::from_str::<Value>(&output("ubus", &["call", "service", "list"]))
        .unwrap_or_default();
    let Some(instances) = doc["sing-box"]["instances"].as_object() else {
        return false;
    };
    snapshot.iter().all(|(pid, ticks)| {
        instances.values().any(|instance| {
            instance["running"] == true
                && instance.s("pid") == *pid
                && instance.items("command").starts_with(&[
                    json!(SB_BIN),
                    json!("run"),
                    json!("-c"),
                    json!("/etc/sing-box/config.json"),
                ])
                && process::ticks(pid).as_ref() == Some(ticks)
        })
    })
}
fn bounded(script: &str, component: bool) -> u8 {
    let mut cmd = command(script, &["stop"]);
    if component {
        cmd.env("PROKOP_STOP_SOURCE", "component");
    }
    let secs = number_env("PROKOP_UPGRADE_STOP_TIMEOUT_SECONDS", 60);
    download::watch(
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
        if secs == 0 { 60 } else { secs },
        || {},
    )
}
fn stop_remaining() -> bool {
    let Some(first) = state::core_processes() else {
        return false;
    };
    if first.is_empty() {
        return true;
    }
    if !owned(&first)
        || state::core_processes().as_ref() != Some(&first)
        || !owned(&first)
        || !exists(SB_INIT)
    {
        return false;
    }
    bounded(SB_INIT, false);
    let mut quiet = false;
    for _ in 0..17 {
        let Some(now) = state::core_processes() else {
            return false;
        };
        if quiet && now.is_empty() {
            return true;
        }
        quiet = now.is_empty();
        pause();
    }
    false
}
impl Action<'_> {
    pub(in crate::router::components::action) fn stop_for_upgrade(&mut self) -> Outcome<()> {
        let init = service_init();
        if exists(&init) {
            let code = bounded(&init, true);
            if code == 2 {
                return Err("Prokop was not stopped: another sing-box process makes the ownership of its runtime ambiguous; the upgrade was not started".into());
            }
            self.upgrading = true;
            if code != 0 && code != 124 {
                return Err(format!("Prokop stop failed ({code})"));
            }
            if code == 124 {
                return Err("Timed out stopping Prokop; the upgrade was not started".into());
            }
        }
        if !stop_remaining() {
            return Err("Old sing-box processes have ambiguous ownership or did not stop".into());
        }
        Ok(())
    }
}
