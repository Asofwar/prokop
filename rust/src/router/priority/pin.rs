//! Monitor a manually pinned node without treating a failed local probe
//! as proof that the remote node is down.
use super::*;

struct Guard {
    section: String,
    selector: String,
    fallback: String,
    url: String,
    check: Value,
}
#[derive(Default)]
struct State {
    node: String,
    failures: u8,
    seen: Option<String>,
    last: Option<(u64, bool)>,
}
fn guards() -> Vec<Guard> {
    section_caches()
        .filter_map(|cache| {
            let v = &cache["pinGuard"];
            let selector = v.s("selector");
            let fallback = v.s("fallback");
            if selector.is_empty() || fallback.is_empty() || selector == fallback {
                return None;
            }
            Some(Guard {
                section: v.s("section"),
                selector,
                fallback,
                url: v.s("url"),
                check: probe::profile(&v["appCheck"], false).unwrap_or_default(),
            })
        })
        .collect()
}
fn event_file() -> String {
    runtime_file("PROKOP_PIN_GUARD_EVENTS_FILE", "pin-guard.json")
}
fn events() -> Value {
    let mut events = read_json(event_file());
    if let Some(items) = events.as_object_mut() {
        items.retain(|_, v| !v.s("to").is_empty());
        events
    } else {
        json!({})
    }
}
/// The guard, not a person, put the selector where it is.
pub(super) fn moved(selector: &str, now: &str) -> bool {
    events()[selector]["to"] == now
}
fn save(events: &Value) {
    if events.as_object().is_none_or(|o| o.is_empty()) {
        remove_file(event_file())
    } else {
        let _ = private_json(event_file(), events);
    }
}
fn message(level: &str, msg: &str) {
    log(level, &format!("pin guard: {msg}"))
}
fn guarded(proxies: &Value, name: &str) -> bool {
    !name.is_empty()
        && !matches!(
            proxies[name].s("type").to_ascii_lowercase().as_str(),
            "" | "selector"
                | "urltest"
                | "fallback"
                | "loadbalance"
                | "direct"
                | "block"
                | "reject"
                | "dns"
        )
}
fn history(proxy: &Value) -> &Value {
    proxy.items("history").last().unwrap_or(&Value::Null)
}
fn get(router: &Router, args: &[&str]) -> Value {
    clash(router, args).unwrap_or_default()
}
impl Guard {
    fn application(&self, router: &Router, tag: &str) -> (String, String) {
        let app = &self.check;
        let result = router
            .module(
                "singbox/node_probe",
                &[
                    "check",
                    &self.section,
                    tag,
                    &app.s("url"),
                    &app.s("expect"),
                    &app.s("min_bytes"),
                    &app.s("max_time"),
                ],
            )
            .output();
        let Ok(output) = result else {
            return ("inconclusive".into(), "node_probe_unavailable".into());
        };
        let v: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
        match v["status"].as_str() {
            Some("success" | "failure" | "inconclusive") => (v.s("status"), v.s("reason")),
            _ => ("inconclusive".into(), "no_verdict".into()),
        }
    }
    fn passes(&self, router: &Router, state: &mut State) -> bool {
        if self.check.is_null() {
            return true;
        }
        let enforce = self.check["mode"] == "enforce";
        if state.last.is_some_and(|(at, ok)| {
            uptime().saturating_sub(at) < number_env("PROKOP_PIN_GUARD_APP_RECHECK_SECONDS", 60)
                && (ok || !enforce)
        }) {
            return true;
        }
        let (status, why) = self.application(router, &state.node);
        state.last = Some((uptime(), status == "success"));
        let rule = &self.section;
        let name = &state.node;
        if status == "inconclusive" {
            message("info",&format!("application check of server '{name}' of rule '{rule}' did not run ({why}); the delay check decides"))
        } else if status == "failure" {
            let note = if enforce {
                ""
            } else {
                "; observe mode, not counted"
            };
            message(
                "info",
                &format!(
                    "server '{name}' of rule '{rule}' failed the application check ({why}){note}"
                ),
            );
            return !enforce;
        }
        true
    }
    fn confirmed(&self, router: &Router, proxies: &Value) -> bool {
        if self.check["mode"] != "enforce" {
            return true;
        }
        let backup = proxies[&self.fallback].s("now");
        if !guarded(proxies, &backup) {
            return true;
        }
        let (status, why) = self.application(router, &backup);
        if status != "failure" {
            return true;
        }
        message("warn",&format!("server '{backup}' of the URLTest group '{}' of rule '{}' failed the application check too ({why}); staying on the chosen server",self.fallback,self.section));
        false
    }
    fn check(
        &self,
        router: &Router,
        state: &mut State,
        proxies: &Value,
        events: &mut Value,
        tested: &mut bool,
    ) -> bool {
        let selector = &proxies[&self.selector];
        if !selector.s("type").eq_ignore_ascii_case("selector") {
            state.node.clear();
            return false;
        }
        let node = selector.s("now");
        let event = &events[&self.selector];
        let changed = !event.is_null() && event["to"] != node;
        if changed {
            remove(events, &self.selector)
        }
        if !guarded(proxies, &node) || node == self.fallback {
            state.node.clear();
            return changed;
        }
        if state.node != node {
            *state = State {
                node: node.clone(),
                ..State::default()
            }
        }
        let last = history(&proxies[&node]);
        let stamp = last.s("time");
        let recent = !stamp.is_empty()
            && state.seen.as_ref().is_some_and(|s| s != &stamp)
            && last.number("delay", 0) > 0;
        let ok = recent || {
            *tested = true;
            get(router, &["get_proxy_latency", &node, "5000", &self.url]).number("delay", 0) > 0
        };
        state.seen = None;
        if ok && self.passes(router, state) {
            state.failures = 0;
            return changed;
        }
        state.failures += 1;
        if state.failures < 3 {
            message(
                "info",
                &format!(
                    "server '{node}' of rule '{}' did not answer ({}/3)",
                    self.section, state.failures
                ),
            );
            return changed;
        }
        if !self.confirmed(router, proxies) {
            state.failures = 2;
            return changed;
        }
        state.failures = 0;
        if clash(
            router,
            &["set_group_proxy", &self.selector, &self.fallback, "auto"],
        )
        .is_none()
        {
            message(
                "warn",
                &format!(
                    "could not switch rule '{}' to its URLTest group '{}'",
                    self.section, self.fallback
                ),
            );
            return changed;
        }
        events[&self.selector] =
            json!({"section":self.section,"from":node,"to":self.fallback,"time":now().as_secs()});
        state.node.clear();
        message("warn",&format!("server '{node}' chosen in rule '{}' did not answer 3 checks in a row; switched the rule to its URLTest group '{}'. Choose the server again when it works.",self.section,self.fallback));
        true
    }
}

fn cycle(router: &Router, guards: &[Guard], states: &mut [State]) {
    let mut payload = get(router, &["get_proxies"]);
    let proxies = &payload["proxies"];
    if proxies.as_object().is_none_or(|o| o.is_empty()) {
        return;
    }
    let mut events = events();
    let mut changed = false;
    let mut tested = false;
    for (g, state) in guards.iter().zip(states.iter_mut()) {
        changed |= g.check(router, state, proxies, &mut events, &mut tested)
    }
    if changed {
        save(&events)
    }
    if tested {
        payload = get(router, &["get_proxies"])
    }
    for state in states.iter_mut().filter(|s| !s.node.is_empty()) {
        state.seen = Some(history(&payload["proxies"][&state.node]).s("time"))
    }
}

pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let process = process::Worker::new(
        router,
        "singbox/pin_guard",
        "PROKOP_PIN_GUARD_PID_FILE",
        "pin-guard.pid",
    );
    match arg(args, 0) {
        "stop-runtime" => process.stop(),
        "start-runtime" => {
            process.stop();
            let guards = guards();
            let mut events = events();
            if let Some(items) = events.as_object_mut() {
                let before = items.len();
                items.retain(|selector, v| {
                    guards
                        .iter()
                        .any(|g| g.selector == *selector && v["to"] == g.fallback)
                });
                if items.len() != before {
                    save(&events)
                }
            }
            if !guards.is_empty() {
                process.start()?;
            }
        }
        "worker" => {
            let guards = guards();
            if guards.is_empty() {
                return Ok(0);
            }
            let mut states: Vec<_> = guards.iter().map(|_| State::default()).collect();
            let cycles = number_env("PROKOP_PIN_GUARD_CYCLES", 0);
            let wait = Duration::from_millis(number_env("PROKOP_PIN_GUARD_INTERVAL_MS", 20000));
            for n in 1.. {
                cycle(router, &guards, &mut states);
                if n == cycles {
                    break;
                }
                std::thread::sleep(wait)
            }
        }
        _ => {
            return Err(Failure(
                1,
                "Usage: singbox/pin_guard <start-runtime|stop-runtime|worker>".into(),
            ))
        }
    }
    Ok(0)
}
