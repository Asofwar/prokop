use super::*;

fn sections(router: &Router, package: &str, file: &str) -> Result<Vec<Value>> {
    let mut cursor = router.cursor()?;
    let mut types = std::collections::HashSet::new();
    let mut result = Vec::new();
    for line in read(file).lines() {
        let mut fields = line.split_whitespace();
        if fields.next() != Some("config") {
            continue;
        }
        let kind = fields.next().unwrap_or_default().trim_matches(['\'', '"']);
        if kind.is_empty() || !types.insert(kind) {
            continue;
        }
        let mut rows = cursor.sections(package, kind);
        for row in array(&mut rows).drain(..) {
            result.push(row)
        }
    }
    Ok(result)
}

pub(super) fn network(router: &Router) -> Result<String> {
    let mut lines = String::new();
    for row in sections(router, "network", "/etc/config/network")? {
        let name = row.s(".name");
        if name.is_empty() {
            continue;
        }
        lines.push_str(&format!("network.{name}={}\n", row.s(".type")));
        for (key, v) in row.as_object().into_iter().flatten() {
            if key.starts_with('.') {
                continue;
            }
            for item in v
                .as_array()
                .map_or_else(|| std::slice::from_ref(v), Vec::as_slice)
            {
                lines.push_str(&format!("network.{name}.{key}={}\n", quoted(&text(item))))
            }
        }
    }
    Ok(lines)
}

pub(super) fn readonly(router: &Router) -> Result<Value> {
    let catalog = autotune::catalog::Catalog::load(router)?;
    let mut out = Vec::new();
    for row in sections(router, &uci::package(), &path())? {
        let kind = row.s(".type");
        let mut safe = json!({".name":row[".name"],".type":kind});
        let extra: &[&str] = match kind.as_str() {
            "section_interface" | "urltest" | "priority_group" => &["name", "display_name"],
            "priority_level" => &["name", "display_name", "group", "order"],
            _ => &[],
        };
        for key in [
            "action",
            "enabled",
            "interface",
            "interfaces",
            "label",
            "section",
            "sort_by_latency",
            "urltest_enabled",
            "urltests",
            "priority_groups",
        ]
        .iter()
        .chain(extra)
        {
            if !row[*key].is_null() {
                safe[*key] = row[*key].clone()
            }
        }
        if let Some(Value::Object(view)) = catalog.view(&row) {
            for (k, v) in view {
                safe[k] = v
            }
        }
        out.push(safe)
    }
    Ok(Value::Array(out))
}
fn router_hosts(config: &Value) -> Vec<String> {
    fn normalize(host: &str) -> String {
        host.trim_matches(['[', ']']).to_ascii_lowercase()
    }
    let controller = config["experimental"]["clash_api"].s("external_controller");
    let Some((host, _)) = controller
        .rsplit_once(':')
        .filter(|(_, p)| decimal(p).is_some())
    else {
        return vec![];
    };
    let wildcard = |h: &str| matches!(h, "" | "::" | "0.0.0.0");
    let mut hosts = Vec::new();
    let mut add = |h: String| {
        if !wildcard(&h)
            && !matches!(h.as_str(), "::1" | "localhost")
            && !h.starts_with("127.")
            && !hosts.contains(&h)
        {
            hosts.push(h)
        }
    };
    let host = normalize(host);
    if wildcard(&host) {
        for row in config.items("inbounds") {
            add(normalize(&row.s("listen")))
        }
    } else {
        add(host)
    }
    hosts
}

pub(super) fn dashboard(router: &Router) -> Result<Value> {
    let data = read_json(router.settings()?.s("config_path"));
    let mut groups = json!({});
    for row in data.items("outbounds") {
        let tag = row.s("tag");
        if row["type"] != "urltest" || tag.is_empty() {
            continue;
        }
        let url = if row.s("url").contains(['?', '#', '@']) {
            json!("")
        } else {
            row["url"].clone()
        };
        groups[&tag] = json!({
            "displayName":tag,"outbounds":row.items("outbounds"),"url":url,"interval":row["interval"],
            "tolerance":row["tolerance"],"idle_timeout":row["idle_timeout"],
            "interrupt_exist_connections":row["interrupt_exist_connections"]
        })
    }
    let file = runtime_file("PROKOP_PIN_GUARD_EVENTS_FILE", "pin-guard.json");
    let mut events = json!({});
    for (tag, row) in read_json(file).as_object().into_iter().flatten() {
        if !row.s("from").is_empty() && !row.s("to").is_empty() {
            events[tag] = json!({"section":row.s("section"),"from":row.s("from"),"to":row.s("to"),"time":row.number("time",0)})
        }
    }
    Ok(
        json!({"urltestGroups":groups,"clashControllerHosts":router_hosts(&data),"pinGuardEvents":events,"subscriptionPauses":subscriptions::pauses(),
            "temporaryNodes":priority::temporary::active()}),
    )
}
