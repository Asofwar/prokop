use super::*;
fn bool_arg(s: &str) -> bool {
    matches!(s, "1" | "true")
}
fn int(s: &str) -> i64 {
    s.parse().unwrap_or_default()
}
fn byedpi(args: &[&str]) -> Value {
    json!({"installed":bool_arg(arg(args,0)),
"package_installed":bool_arg(arg(args,1)),
"provider_available":bool_arg(arg(args,2)),
"provider_path":arg(args,3),
"version":arg(args,4),
"configured":bool_arg(arg(args,5)),
"enabled_rule_count":int(arg(args,6)),
"expected_process_count":int(arg(args,7)),
"running_process_count":int(arg(args,8)),
"supervisor_process_count":int(arg(args,9)),
"restart_count":int(arg(args,10)),
"runtime_unstable":bool_arg(arg(args,11)),
"standalone_service_enabled":bool_arg(arg(args,12)),
"standalone_service_running":bool_arg(arg(args,13)),
"listen_address":arg(args,14),
"port_base":int(arg(args,15)),
"outbounds_configured":bool_arg(arg(args,16)),
"routes_configured":bool_arg(arg(args,17)),
"ready":bool_arg(arg(args,18)),
"conflict":bool_arg(arg(args,19)),
"status_message":arg(args,20)})
}
fn zapret(args: &[&str], second: bool) -> Value {
    let shift = usize::from(second);
    let mut data = json!({"installed":bool_arg(arg(args,0)),
"package_installed":bool_arg(arg(args,1)),
"provider_available":bool_arg(arg(args,2)),
"provider_path":arg(args,3),
"files_available":bool_arg(arg(args,4)),
"ipset_available":bool_arg(arg(args,5)),
"version":arg(args,6),
"configured":bool_arg(arg(args,7)),
"enabled_rule_count":int(arg(args,8)),
"expected_process_count":int(arg(args,9)),
"running_process_count":int(arg(args,10)),
"supervisor_process_count":int(arg(args,11)),
"standalone_service_enabled":bool_arg(arg(args,12)),
"standalone_service_running":bool_arg(arg(args,13)),
"standalone_config_present":bool_arg(arg(args,14)),
"standalone_conflict":bool_arg(arg(args,15)),
"luci_app_installed":bool_arg(arg(args,16)),
"queue_base":int(arg(args,17)),
"queue_range_end":int(arg(args,18)),
"queue_overlap":bool_arg(arg(args,19)),
"ready":bool_arg(arg(args,21-shift)),
"conflict":bool_arg(arg(args,22-shift)),
"outbounds_configured":bool_arg(arg(args,23-shift)),
"routes_configured":bool_arg(arg(args,24-shift)),
"status_message":arg(args,25-shift)});
    if !second {
        data["legacy_runtime_present"] = bool_arg(arg(args, 20)).into();
    }
    data
}

pub(in crate::router) fn action(_: &Router, args: &[&str]) -> Result<u8> {
    let (mode, a, b, c, d) = (
        arg(args, 0),
        arg(args, 1),
        arg(args, 2),
        arg(args, 3),
        arg(args, 4),
    );
    let data = match mode {
        "byedpi-validation" => {
            let valid = bool_arg(a);
            let needles = if valid {
                vec![]
            } else {
                input()
                    .split('\n')
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            };
            json!({"valid":valid,"message":b,"needle":c,"needles":needles})
        }
        "stdin-first-nonempty-field" | "stdin-first-line-version-field" => {
            let data = input();
            let value = if mode == "stdin-first-nonempty-field" {
                data.split_ascii_whitespace().next()
            } else {
                data.lines()
                    .next()
                    .and_then(|line| line.rsplit_once("version"))
                    .and_then(|(_, s)| s.split_ascii_whitespace().next())
            };
            if let Some(v) = value {
                println!("{v}")
            }
            return Ok(0);
        }
        "byedpi-restart-count-file" => {
            let count = read(a)
                .lines()
                .filter(|s| {
                    s.split_once("ciadpi for rule ")
                        .is_some_and(|(_, tail)| tail.contains(" exited with code"))
                })
                .count();
            println!("{count}");
            return Ok(0);
        }
        "has-socks-outbound"
        | "has-direct-mark-outbound"
        | "has-route-rule"
        | "has-route-rule-for-inbound" => {
            let doc = read_json(a);
            let ok = if mode.starts_with("has-route") {
                doc["route"].items("rules").iter().any(|r| {
                    if mode == "has-route-rule" {
                        r["action"] == "route" && r["inbound"] == b && r["outbound"] == c
                    } else {
                        matches!(r["action"].as_str(), Some("route" | "reject"))
                            && status::has(&r["inbound"], b)
                    }
                })
            } else {
                doc.items("outbounds").iter().any(|o| {
                    o["tag"] == b
                        && if mode == "has-socks-outbound" {
                            o["type"] == "socks"
                                && o["server"] == c
                                && o.number("server_port", 0) == int(d)
                        } else {
                            o["type"] == "direct" && o.number("routing_mark", 0) == int(c)
                        }
                })
            };
            return Ok(u8::from(!ok));
        }
        "inbound-summary" | "endpoint-summary" => {
            let doc = read_json(a);
            let list = if mode == "inbound-summary" {
                "inbounds"
            } else {
                "endpoints"
            };
            if let Some(v) = doc.items(list).iter().find(|v| v["tag"] == b) {
                json!({"exists":1,"type":v.s("type"),"listen":v.s("listen"),"listen_port":v.number("listen_port",0)})
            } else {
                json!({"exists":0})
            }
        }
        "byedpi-status" => byedpi(&args[1..]),
        "zapret-status" | "zapret2-status" => zapret(&args[1..], mode == "zapret2-status"),
        "byedpi-check" | "zapret-check" | "zapret2-check" => {
            let name = mode.trim_end_matches("-check");
            json!({(format!("{name}_installed")):bool_arg(a),(format!("{name}_package_installed")):bool_arg(b),(format!("{name}_provider_path")):c})
        }
        _ => return Ok(1),
    };
    println!("{}", json_text(&data));
    Ok(0)
}
