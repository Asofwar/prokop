use super::*;
pub(super) fn tables() -> Option<Vec<String>> {
    Some(
        capture(&mut command("nft", &["list", "tables"]))?
            .lines()
            .filter_map(|s| s.trim().strip_prefix("table inet ").map(String::from))
            .collect(),
    )
}
pub(in crate::router::autotune) fn table_state(name: &str) -> &'static str {
    match tables() {
        None => "unknown",
        Some(names) if names.iter().any(|n| n == name) => "present",
        _ => "absent",
    }
}
pub(in crate::router::autotune) fn listing(args: &[&str]) -> Option<Vec<Value>> {
    let mut data: Value = serde_json::from_str(&capture(&mut command("nft", args))?).ok()?;
    Some(std::mem::take(data.get_mut("nftables")?.as_array_mut()?))
}
pub(in crate::router::autotune) fn table(name: &str) -> Option<Vec<Value>> {
    listing(&["-j", "list", "table", "inet", name])
}
fn without_counters(v: &mut Value) {
    match v {
        Value::Array(arr) => arr.iter_mut().for_each(without_counters),
        Value::Object(map) => {
            for (k, x) in map {
                if k == "counter" && x.is_object() {
                    *x = json!({"packets":0,"bytes":0});
                } else {
                    without_counters(x);
                }
            }
        }
        _ => {}
    }
}
fn lookup(ip: &str, mark: &str) -> Option<Value> {
    let routes: Value = serde_json::from_str(&output(
        ip_command::read_only(),
        &[
            "-j",
            "route",
            "get",
            ip,
            "mark",
            mark,
            "ipproto",
            "tcp",
            "sport",
            &FIRST.to_string(),
            "dport",
            "443",
            "uid",
            "0",
        ],
    ))
    .ok()?;
    let r = routes.as_array()?.first()?.as_object()?;
    let mut result = json!({"type":"unicast"});
    for k in ["dev", "gateway", "prefsrc", "type"] {
        if let Some(s) = r.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            result[k] = s.into();
        } else if k != "type" {
            result[k] = Value::Null;
        }
    }
    Some(result)
}
impl Trial<'_> {
    pub(in crate::router::autotune) fn guards(&self) -> Vec<String> {
        let names = tables();
        let mut guards = vec![];
        for name in [
            "ProkopConfigRestoreDpiGuard".into(),
            format!("{}DpiGuard", self.prod),
        ] {
            if names.as_ref().is_none_or(|list| list.contains(&name)) {
                guards.push(name);
            }
        }
        if quiet(
            "nft",
            &[
                "list",
                "chain",
                "inet",
                &self.prod,
                "prokop_transition_guard",
            ],
        ) {
            guards.push(format!("{}:prokop_transition_guard", self.prod));
        }
        guards
    }
    pub(super) fn route(&self, ip: &str) -> Value {
        let (Some(mut result), Some(unmarked)) = (lookup(ip, &self.mark), lookup(ip, "0")) else {
            return json!({"ok":false,"reason":"route_unavailable"});
        };
        let reason = if result["dev"] == "lo" || result["type"] != "unicast" {
            Some("probe_route_local")
        } else if ["dev", "gateway", "prefsrc"]
            .iter()
            .any(|k| result[*k] != unmarked[*k])
        {
            Some("probe_route_differs_from_socket_route")
        } else {
            None
        };
        result["unmarked"] = unmarked;
        result["ok"] = reason.is_none().into();
        if let Some(s) = reason {
            result["reason"] = s.into();
        }
        result
    }
    fn child_records(&self) -> Vec<String> {
        let mut records = vec![];
        for e in fs::read_dir(self.catalog.constants.s("ZAPRET_CHILD_PID_DIR"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".pid") {
                continue;
            }
            let suffix = process::Identity::load(e.path())
                .map_or_else(|| "invalid".into(), |id| format!("{}:{}", id.pid, id.ticks));
            records.push(format!("{name}={suffix}"));
        }
        records.sort_unstable();
        records
    }
    pub(super) fn snapshot(&self, ip: &str) -> (Vec<Value>, Value) {
        let mut prod = table(&self.prod);
        let digest = if let Some(data) = prod.as_mut() {
            data.iter_mut().for_each(without_counters);
            snapshots::store::hash(&serde_json::to_string(data).unwrap_or_default())
        } else {
            "absent".into()
        };
        let other: Vec<_> = self
            .queues()
            .into_iter()
            .filter(|q| !self.in_range(q.number("queue", 0) as u64))
            .map(|q| format!("{}:{}", q["queue"], q.s("portid")))
            .collect();
        let route = (!ip.is_empty()).then(|| self.route(ip));
        let state = json!({"prokop_table_hash":digest,"queues":other,"zapret_children":self.child_records(),"guards":self.guards(),
               "ip_rules_hash":snapshots::store::hash(&output(ip_command::read_only(),&["-j","rule"])),"route":route});
        (prod.unwrap_or_default(), state)
    }
    pub(super) fn contract(&self, ip: &str, route: &Value) -> Value {
        let ruleset = listing(&["-j", "-t", "list", "ruleset"]).unwrap_or_default();
        let mut sets = json!({});
        for name in contract::reply_sets(&ruleset, &self.prod) {
            for mut row in
                listing(&["-j", "list", "set", "inet", &self.prod, &name]).unwrap_or_default()
            {
                if row["set"].is_object() {
                    sets[&name] = Value::Array(std::mem::take(array(&mut row["set"]["elem"])));
                }
            }
        }
        let mut legacy = vec![];
        for name in ["ip_tables_names", "ip6_tables_names"] {
            legacy.extend(
                read(self.net.join(name))
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from),
            );
        }
        let rules = serde_json::from_str(&output(ip_command::read_only(), &["-j", "rule"]))
            .ok()
            .filter(Value::is_array)
            .unwrap_or_else(|| json!("unavailable"));
        let mut opts = json!({"probe_mark":self.mark,"own_table":TABLE,"own_priority":-151,"prod_table":self.prod,
            "target":ip,"probe_saddr":route["prefsrc"],"reply_dev":route["dev"],"sport_range":[FIRST,LAST],
            "dport":443,"uids":[0,2147483647],"legacy_tables":legacy});
        opts["sets"] = sets;
        let mut result = contract::evaluate(&ruleset, &rules, &opts, &self.catalog.constants);
        result["sets"] = opts["sets"].take();
        result
    }
}
