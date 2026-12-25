//! Validate one immutable UCI view. Keep verdicts on stdout for the rule
//! editor, warnings in syslog, and never commit a setting while validating.
use super::*;
mod actions;
mod dns;
mod policies;
mod references;
mod requirements;
mod rules;
mod selectors;
mod settings;
pub(super) use policies::policies;
pub(super) use selectors::level;
type Check = std::result::Result<(), String>;
const DEVICES: [&str; 3] = [
    "source_ip_cidr",
    "excluded_source_ip_cidr",
    "fully_routed_ips",
];

fn digits(v: &str) -> bool {
    !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())
}
fn list(s: &Value, key: &str) -> Vec<String> {
    if !s[key].is_array() {
        return s
            .s(key)
            .split_ascii_whitespace()
            .map(str::to_string)
            .collect();
    }
    s.items(key)
        .iter()
        .map(|v| text(v).trim().to_string())
        .filter(|v| !v.is_empty())
        .collect()
}
fn has_domains(data: &Value) -> bool {
    ["domain", "domain_suffix", "domain_keyword", "domain_regex"]
        .iter()
        .any(|k| !data["domains"].items(k).is_empty())
}
fn required(v: &str, label: &str) -> Check {
    let advice = "Use sing-box duration format like 1d, 12h or 30m. Aborted.";
    if v.is_empty() {
        return Err(format!("Missing duration value for {label}. {advice}"));
    }
    if check_seconds(v).is_none() {
        return Err(format!("Invalid duration value for {label}: {v}. {advice}"));
    }
    Ok(())
}
fn url(v: &str, label: &str) -> Check {
    if !config::urltest::valid_url(v.trim()) {
        return Err(format!(
            "Invalid URL value for {label}: {v}. Use http:// or https:// URL. Aborted."
        ));
    }
    Ok(())
}
fn validate(data: &Value, providers: &Value, version: Option<String>) -> Check {
    let s = &data["settings"];
    settings::network(s, &data["constants"])?;
    policies(data).map_err(|e| format!("{e} Aborted."))?;
    let dns = dns::Dns::new(data, providers);
    dns.settings()?;
    settings::updates(s)?;
    references::routes(s, providers, data.items("sections"))?;
    rules::check(data, providers, &dns, version)?;
    selectors::overrides(data)?;
    settings::ports(s, data.items("sections"))
}
fn verdict(result: Check) -> u8 {
    if let Err(reason) = result {
        println!("{reason}");
        1
    } else {
        0
    }
}
pub(super) fn mwan_active(interfaces: &[Value]) -> bool {
    requirements::active(interfaces)
}
pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    use references::*;
    let (mode, a, b) = (arg(args, 0), arg(args, 1), arg(args, 2));
    let valid = match mode {
        "stdin-first-line-field" => {
            let body = input();
            if let Some(field) = a
                .parse::<usize>()
                .ok()
                .and_then(|i| i.checked_sub(1))
                .and_then(|i| body.lines().next()?.split_ascii_whitespace().nth(i))
            {
                println!("{field}");
            }
            true
        }
        "country-code-valid" => country(a),
        "enum-valid" => args.get(2..).is_some_and(|v| v.contains(&a)),
        "regex-valid" => regex(a),
        "combined-domain-valid" => domain(a),
        "combined-domain-text-valid" => domains(a),
        "community-service-valid" => community(a, b),
        "ruleset-reference-valid" => ruleset(a, b),
        "plain-domain-ip-list-reference-valid" => plain(a),
        "valid-outbound" | "valid-inbound" => input_json()["type"].is_string(),
        "validate-outbound-detours" => return Ok(verdict(detours(&parse(&input())))),
        "validate-download-section" => {
            return Ok(verdict(download(
                a,
                &json!({"byedpi":flag(b),"zapret":flag(arg(args,3)),"zapret2":flag(arg(args,4))}),
                &parse(&input()),
            )))
        }
        "dhcp-has-https-dns-proxy-options" => return Ok(requirements::dhcp(a)),
        "mwan3-has-enabled-interface" => requirements::mwan(&input()),
        "mwan3-is-active" => {
            if !executable("/etc/init.d/mwan3") {
                return Ok(1);
            }
            mwan_active(values(&router.cursor()?.sections("mwan3", "interface")))
        }
        "check-requirements" | "validate-runtime" | "validate-runtime-fixture" => {
            let fixture = mode.ends_with("-fixture");
            let mut data = router.data(
                "settings",
                json!({"name":uci::package(),"validation":true,"fixture":if fixture{a}else{""}}),
            )?;
            let overrides: Value = if fixture {
                serde_json::from_str(b).unwrap_or_default()
            } else {
                Value::Null
            };
            let c = &mut data["constants"];
            let providers = requirements::providers(c, &overrides);
            if mode == "check-requirements" {
                return Ok(requirements::check(router, &data, &providers));
            }
            if fixture {
                for key in [
                    "COMMUNITY_SERVICES",
                    "BYEDPI_DEFAULT_CMD_OPTS",
                    "ZAPRET_DEFAULT_NFQWS_OPT",
                    "ZAPRET_LEGACY_DEFAULT_NFQWS_OPT",
                    "ZAPRET2_DEFAULT_NFQWS2_OPT",
                    "ZAPRET_ROUTE_MARK_BASE",
                    "ZAPRET_QUEUE_RANGE_SIZE",
                    "ZAPRET2_ROUTE_MARK_BASE",
                    "ZAPRET2_QUEUE_RANGE_SIZE",
                    "NFT_FAKEIP_MARK",
                    "NFT_OUTBOUND_MARK",
                ] {
                    let k = key.to_ascii_lowercase();
                    if !overrides[&k].is_null() {
                        set(c, key, overrides.s(&k));
                    }
                }
            }
            let version =
                (!overrides["sing_box_version"].is_null()).then(|| overrides.s("sing_box_version"));
            return Ok(verdict(validate(&data, &providers, version)));
        }
        _ => {
            eprintln!("Usage: config/validator <operation> ...");
            false
        }
    };
    Ok(u8::from(!valid))
}

#[cfg(feature = "test-fixtures")]
pub(super) fn check_binary_version(path: &str, version: &str) -> String {
    requirements::Version::detect(
        &json!({"SB_VARIANT_STATE_FILE":path,"SB_VERSION_STATE_FILE":version}),
    )
    .name
}
