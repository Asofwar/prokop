use super::*;

const HOOKS: [&str; 2] = ["iptables", "ip6tables"];
fn hook(name: &str) -> PathBuf {
    let dir = env_or("PROKOP_PROC_SYS_DIR", "/proc/sys");
    format!("{dir}/net/bridge/bridge-nf-call-{name}").into()
}
fn hook_value(name: &str) -> Option<String> {
    fs::read_to_string(hook(name))
        .ok()
        .map(|s| s.trim().to_owned())
}
fn write(name: &str, value: &str) -> bool {
    fs::write(hook(name), format!("{value}\n")).is_ok()
        && hook_value(name).as_deref() == Some(value)
}
fn valid(record: &Value) -> bool {
    record.as_object().is_some_and(|o| {
        o.iter().all(|(k, v)| {
            let s = text(v);
            HOOKS.contains(&k.as_str()) && !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
        })
    })
}

pub(super) fn action(restore: bool) -> bool {
    let file = state_dir().join("bridge-netfilter.saved");
    let mut record = read_json(&file);
    let mut ok = true;
    if restore {
        if !file.exists() {
            return true;
        }
        if !valid(&record) {
            log(
                "warn",
                "The saved br_netfilter settings are unreadable; leaving the current ones",
            );
        } else {
            for name in HOOKS {
                if record[name].is_null() {
                    continue;
                }
                let Some(current) = hook_value(name) else {
                    continue;
                };
                let value = record.s(name);
                if current != "0" {
                    log("info",&format!("bridge-nf-call-{name} was changed by another program since Prokop's start; leaving it at {current}"));
                } else if write(name, &value) {
                    log(
                        "debug",
                        &format!("Restored bridge-nf-call-{name} to {value}"),
                    );
                } else {
                    log(
                        "warn",
                        &format!("Failed to restore bridge-nf-call-{name} to {value}"),
                    );
                    ok = false;
                }
            }
        }
        let _ = fs::remove_file(file);
        return ok;
    }
    let on: Vec<_> = HOOKS
        .into_iter()
        .filter_map(|name| hook_value(name).filter(|s| s != "0").map(|v| (name, v)))
        .collect();
    if on.is_empty() {
        return true;
    }
    if !valid(&record) {
        if file.exists() {
            log("warn","The saved br_netfilter settings are unreadable; Prokop will not restore them at stop");
            let _ = fs::remove_file(&file);
        }
        record = json!({});
    }
    let mut changed = false;
    for (name, val) in &on {
        if record[*name].is_null() {
            record[*name] = val.as_str().into();
            changed = true;
        }
    }
    if changed && private_json(file, &record).is_err() {
        log(
            "warn",
            "Could not save the br_netfilter settings; they will not be restored at stop",
        );
    }
    log(
        "debug",
        "br_netfilter is enabled; disabling it for transparent proxy routing",
    );
    for (name, _) in on {
        ok &= write(name, "0");
    }
    ok
}

pub(in crate::router) fn status() -> Value {
    let record = read_json(state_dir().join("bridge-netfilter.saved"));
    let mut result = json!({});
    let mut disabled = false;
    let mut loaded = false;
    for name in HOOKS {
        let value = hook_value(name);
        loaded |= value.is_some();
        disabled |= valid(&record) && !record[name].is_null() && value.as_deref() == Some("0");
        result[name] = value.into()
    }
    result["loaded"] = loaded.into();
    result["disabled_by_prokop"] = disabled.into();
    result
}
