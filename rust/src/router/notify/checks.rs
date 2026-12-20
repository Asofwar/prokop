use super::*;
fn should_run() -> bool {
    read(state_dir().join("shutdown_correctly")) == "0\n" && !stop_requested()
}
fn label(section: &Value) -> String {
    let name = section.s("label");
    if name.trim().is_empty() {
        section.s(".name")
    } else {
        name.trim().into()
    }
}
fn query(args: &[&str]) -> Value {
    serde_json::from_str(&output(&prokop_bin(), args)).unwrap_or_default()
}
fn down(state: &mut Value) -> bool {
    let fails = num(&state["fails"]).saturating_add(1);
    state["fails"] = fails.into();
    if fails >= 2 && state["down"] != true {
        state["down"] = true.into();
        true
    } else {
        false
    }
}
fn nodes(s: &mut Value, sections: &[&Value], events: &mut Vec<Value>) {
    if !should_run() || lock::busy(reload_dir()) {
        return;
    }
    let proxies = query(&["clash_api", "get_proxies"]);
    if !proxies["proxies"].is_object() {
        if down(&mut s["service"]) {
            events.push(json!({"category":"node","kind":"service_down"}))
        }
        return;
    }
    if s["service"]["down"] == true {
        events.push(json!({"category":"node","kind":"service_up"}))
    }
    s["service"] = json!({});
    let mut seen = json!({});
    let tags = sections
        .iter()
        .map(|v| (v, out_tag(&v.s(".name"))))
        .filter(|(_, tag)| proxies["proxies"][tag].is_object())
        .collect::<Vec<_>>();
    for batch in tags.chunks(4) {
        let jobs = batch
            .iter()
            .map(|(section, tag)| {
                let child = command(
                    &prokop_bin(),
                    &["clash_api", "get_proxy_latency", tag, "5000"],
                )
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
                (section, child)
            })
            .collect::<Vec<_>>();
        for (section, job) in jobs {
            let name = section.s(".name");
            let mut node = s["nodes"][&name].take();
            if !node.is_object() {
                node = json!({})
            }
            if let Ok(out) = job.and_then(|child| child.wait_with_output()) {
                let value: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
                let kind = if out.status.success()
                    && value.s("delay").parse::<f64>().is_ok_and(|v| v > 0.)
                {
                    let recovered = node["down"] == true;
                    node = json!({});
                    recovered.then_some("node_up")
                } else if value["error"] == "latency_failed" && down(&mut node) {
                    Some("node_down")
                } else {
                    None
                };
                if let Some(kind) = kind {
                    events.push(
                        json!({"kind":kind,"category":"node","section":name,"name":label(section)}),
                    )
                }
            }
            seen[name] = node;
        }
    }
    s["nodes"] = seen;
}
fn subscriptions(c: &Config, s: &mut Value, sections: &[&Value], events: &mut Vec<Value>, t: u64) {
    for section in sections
        .iter()
        .filter(|v| !v["__inputs"].items("sources").is_empty())
    {
        let name = section.s(".name");
        let items = query(&["get_subscription_metadata", &name]);
        let items = if items.is_object() {
            std::slice::from_ref(&items)
        } else {
            values(&items)
        };
        for item in items.iter().filter(|v| v.is_object()) {
            let source = num(&item["sourceIndex"]).max(1);
            let mut e = json!({"category":"subscription","section":name,"name":label(section),"source":source});
            let expire = num(&item["expire"]);
            if expire != 0 && expire <= t.saturating_add(c.days * 86400) {
                let mut warning = e.clone();
                warning["expire"] = expire.into();
                if expire <= t {
                    warning["kind"] = "subscription_expired".into();
                    warning["mark"] = expire.into()
                } else {
                    let days = (expire - t) / 86400;
                    warning["kind"] = "subscription_expiring".into();
                    warning["days"] = days.into();
                    warning["mark"] =
                        format!("{expire}:{}", if days == 0 { "last" } else { "first" }).into()
                }
                events.push(warning)
            }
            let traffic = &item["traffic"];
            let total = num(&traffic["total"]);
            if total == 0 || traffic["remaining"].is_null() {
                continue;
            }
            let remaining = num(&traffic["remaining"]);
            let percent = u128::from(remaining) * 100 / u128::from(total);
            e["mark"] = format!("{total}:{expire}").into();
            if remaining == 0 {
                e["kind"] = "subscription_traffic_exhausted".into()
            } else if percent < 10 {
                e["kind"] = "subscription_traffic_low".into();
                e["remaining"] = remaining.into();
                e["total"] = total.into();
                e["percent"] = (percent as u64).into()
            } else {
                if let Some(keys) = s["sent_keys"].as_object_mut() {
                    for kind in ["subscription_traffic_low", "subscription_traffic_exhausted"] {
                        let prefix = format!("{kind}:{name}:{source}:");
                        keys.retain(|k, _| !k.starts_with(&prefix));
                    }
                }
                continue;
            }
            events.push(e);
        }
    }
}
pub(super) fn tick(
    router: &Router,
    c: &Config,
    s: &mut Value,
    events: &mut Vec<Value>,
    t: u64,
) -> Result<()> {
    let mut due = |key: &str, env: &str, default: u64| {
        if t.saturating_sub(num(&s[key])) < number_env(env, default).saturating_sub(5) {
            return false;
        }
        s[key] = t.into();
        true
    };
    let check_nodes = due("node_checked", "PROKOP_NOTIFY_NODE_CHECK_SECONDS", 300);
    let check_subs = due(
        "subscription_checked",
        "PROKOP_NOTIFY_SUBSCRIPTION_CHECK_SECONDS",
        3600,
    ) && c.wants("subscription");
    if check_nodes && !c.wants("node") {
        s["nodes"] = json!({});
        s["service"] = json!({})
    }
    if (!check_subs && (!check_nodes || !c.wants("node"))) || !should_run() {
        return Ok(());
    }
    let snapshot = router.data("subscriptions", json!({}))?;
    let sections = snapshot
        .items("sections")
        .iter()
        .filter(|v| v.flag("enabled", true) && connection(&v.s("action")))
        .collect::<Vec<_>>();
    if check_nodes && c.wants("node") {
        nodes(s, &sections, events)
    }
    if check_subs && should_run() {
        subscriptions(c, s, &sections, events, t)
    }
    Ok(())
}
