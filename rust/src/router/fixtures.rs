//! Thin adapters for host integration tests. Never enabled in OpenWrt builds.
use super::*;
mod ruleset;

// Test a real worker with one or more of its peer operations isolated.
// Only a registered handler may be substituted, and only in the test binary.
pub(super) fn stub(router: &Router, module: &str, args: &[&str]) -> Option<ExitCode> {
    if let ["hold-lock", path] = args {
        if matches!(module, "autotune/apply" | "autotune/isolation") {
            return Some(autotune::guard::test_hold(router, module, Path::new(path)));
        }
    }
    let root = PathBuf::from(env::var_os("PROKOP_TEST_MODULES")?);
    let file = root.join(module);
    if !root.is_absolute() || !file.is_file() {
        return None;
    }
    let result = std::process::Command::new(file).args(args).status();
    let code = result.ok().and_then(|s| s.code()).unwrap_or(1);
    Some(ExitCode::from(code as u8))
}

fn csv(text: &str) -> Vec<&str> {
    text.split(',').filter(|s| !s.is_empty()).collect()
}

fn matching(router: &Router, path: &str, firewall: bool) -> Result<Value> {
    let snapshot = router.data("settings", json!({"fixture":path,"validation":true}))?;
    let mut out = json!({});
    for raw in snapshot.items("sections") {
        let rule = nft::Rule::new(raw);
        let data = &raw["__inputs"];
        let priority = !rule.policy.is_empty();
        out[raw.s(".name")] = if firewall {
            let domains = [
                ("domain", "domains"),
                ("domain_suffix", "domains"),
                ("domain_keyword", "generic"),
                ("domain_regex", "generic"),
            ]
            .iter()
            .any(|(key, kind)| !nft::condition(raw, key, kind).is_empty());
            json!({
                "domains": domains,
                "ip_cidr": priority.then(|| csv(&rule.targets)),
                "source_ip_cidr": csv(&rule.sources),
                "excluded_source_ip_cidr": csv(&rule.exclude),
                "ports": priority.then(|| csv(&rule.ports)),
            })
        } else {
            json!({
                "domains": data["domains"], "ip_cidr": data["ip_cidr"],
                "source_ip_cidr": data["source_ip_cidr"],
                "excluded_source_ip_cidr": data["excluded_source_ip_cidr"],
                "fully_routed_ips": raw.list("fully_routed_ips"),
                "ports": csv(&rule.ports), "interfaces": data["interfaces"],
            })
        };
    }
    Ok(out)
}

fn routes(router: &Router, inputs: &[Value]) -> Result<Value> {
    let catalog = autotune::catalog::Catalog::load(router)?;
    let mut resolver = routing::Resolver::default();
    let mut results = Vec::with_capacity(inputs.len());
    for v in inputs {
        let target = &v["target"];
        let mut t = routing::Target::tls(&target.s("host"), &target.s("ip"));
        t.fakeip = target["fakeip"].as_bool().unwrap_or(t.fakeip);
        t.port = target["port"].as_u64().unwrap_or(443);
        t.network = target.opt("network", "tcp");
        t.source = target.s("source");
        t.assume = target.on("assume");
        let out = if v["rule"].is_object() {
            routing::rule_fixture(&v["rule"], &t)
        } else {
            let sections = routing::config::parse(&v.s("sections"));
            resolver.resolve(&v["config"], &sections, &t, &catalog)
        };
        results.push(out);
    }
    Ok(Value::Array(results))
}

fn batch(router: &Router, mode: &str, path: &str) -> Result<Value> {
    let values = read_json(path);
    let inputs = values
        .as_array()
        .ok_or_else(|| invalid("Expected JSON array"))?;
    if mode == "route" {
        return routes(router, inputs);
    }
    let mut out = Vec::with_capacity(inputs.len());
    for v in inputs {
        let value = match mode {
            "dns" => {
                let settings = &v["settings"];
                let mut selection = generator::dns::Selection::load(settings, &Value::Null, false)?;
                selection.main_index = v["index"].as_u64().unwrap_or(0) as usize;
                let state = selection.json();
                let data = generator::dns::Dns::with_state(settings, &state, false)?;
                json!({"state":state,"servers":data.servers,"rules":data.rules,"inbounds":data.inbounds})
            }
            "domain" => {
                let kind = match &*v.s("kind") {
                    "keyword" => "domain_keyword",
                    "regex" => "domain_regex",
                    _ => "domain_suffix",
                };
                json!(nft::domain_value(&v.s("value"), kind))
            }
            "stat" => json!(v
                .as_str()
                .and_then(process::stat_fields)
                .map(|words| words.collect::<Vec<_>>())),
            "marks" => json!({"core":router.data("constants",json!({}))?,
                "sb":{"OUTBOUND_MARK":generator::OUTBOUND_MARK,
                "ZAPRET_ROUTE_MARK_BASE":providers::mark("zapret",0)?-1,
                "ZAPRET2_ROUTE_MARK_BASE":providers::mark("zapret2",0)?-1}}),
            "constants" => router.data("constants", json!({}))?,
            _ => autotune::manager::fixtures::batch(mode, v)
                .ok_or_else(|| invalid("Unknown test batch"))?,
        };
        out.push(value);
    }
    Ok(Value::Array(out))
}

pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let result = match args {
        ["autotune-state", mode, file] => {
            autotune::manager::fixtures::inspect(router, mode, &read_json(file))?
        }
        ["country", input, previous, bootstrap] => {
            generator::detect_countries(&read_json(input), &read_json(previous), bootstrap)
        }
        ["package-lists", apk @ ("0" | "1")] => {
            return components::action::check_list_update(router, *apk == "1");
        }
        ["version", variant, version] => {
            println!("{}", validation::check_binary_version(variant, version));
            return Ok(0);
        }
        ["proxy-latency", tag] => {
            print!(
                "{}",
                clash(
                    router,
                    &["get_proxy_latency", tag, "2000", "https://example.org/"]
                )
                .ok_or_else(failed)?
            );
            return Ok(0);
        }
        ["quoted", value] => {
            println!("{}", quoted(value));
            return Ok(0);
        }
        ["tag", base, suffix] => {
            println!("{}", config::tag(base, suffix));
            return Ok(0);
        }
        ["ipv6-available"] => return Ok(u8::from(!config::ipv6_available())),
        ["autotune-held"] => {
            println!(
                "{}",
                if autotune::guard::held(router) {
                    "held"
                } else {
                    "free"
                }
            );
            return Ok(0);
        }
        ["autotune-acquire"] => return Ok(u8::from(!autotune::guard::test_acquire(router))),
        ["catalog-entry", path] => {
            autotune::catalog::Catalog::load(router)?.validate(&read_json(path))
        }
        ["strategy", provider, raw] => {
            let catalog = autotune::catalog::Catalog::load(router)?;
            catalog
                .view(&json!({"action":provider,"nfqws_opt":raw}))
                .unwrap_or_default()
        }
        ["identity", pid] if process::valid_pid(pid) => {
            let ticks = process::ticks(pid).ok_or_else(|| invalid("Missing PID"))?;
            let parent = process::stat_field(pid, 1).ok_or_else(|| invalid("Missing parent"))?;
            println!("{ticks} {parent}");
            return Ok(0);
        }
        ["sing-box", params @ ..] => return ruleset::command(params),
        ["record", file, rest @ ..] => {
            ruleset::record(file, rest.first())?;
            return Ok(0);
        }
        ["resolve-steps", config, spec] => return ruleset::steps(router, config, spec),
        ["native-routes", path] => native::test_routes(
            router
                .data("network", json!({"fixture":path}))?
                .items("sections"),
        )?,
        ["enqueue", category, event] => {
            require(notify::enqueue(
                router,
                category,
                serde_json::from_str(event).map_err(|_| failed())?,
            )?)?;
            return Ok(0);
        }
        ["uci-get", key] => {
            let mut cursor = router.cursor()?;
            require(cursor.exists(key)?)?;
            println!("{}", cursor.get(key)?);
            return Ok(0);
        }
        ["recover"] => autotune::manager::fixtures::recover(),
        ["batch", mode, path] => batch(router, mode, path)?,
        ["subscription-sources", path] => {
            router.data("subscriptions", json!({"fixture":path}))?["sections"].take()
        }
        ["conditions", path] => matching(router, path, false)?,
        ["firewall", path] => matching(router, path, true)?,
        _ => return Err(invalid("Unknown test adapter")),
    };
    println!("{result}");
    Ok(0)
}
