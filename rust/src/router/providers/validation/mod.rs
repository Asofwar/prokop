//! Shared by the CLI, the service launch plan and configuration validation.
//! Parsing is token-based. A value is never evaluated by a shell.
mod flags;
use super::*;
use flags::*;

pub(in crate::router) fn normalize(value: &str, default: &str) -> String {
    let raw = if value.is_empty() { default } else { value };
    raw.split([' ', '\t', '\n', '\r'])
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
fn failure(msg: impl Into<String>, tokens: &[&str]) -> Value {
    json!({"valid":false,"message":msg.into(),"needle":arg(tokens,0),"needles":tokens})
}
fn success() -> Value {
    json!({"valid":true,"message":"","needle":"","needles":[]})
}
fn controlled(t: &str, next: &str) -> Option<Value> {
    let base = t.split('=').next()?;
    let msg = if matches!(base, "--ip" | "--port") || t.starts_with("-p") || t.starts_with("-i") {
        let suffix = if matches!(t, "--ip" | "-i" | "--port" | "-p")
            && !next.is_empty()
            && !next.starts_with('-')
        {
            format!(" {next}")
        } else {
            String::new()
        };
        format!("ByeDPI listen address and port are assigned by Prokop and must not be set in the strategy: {t}{suffix}")
    } else if t == "--transparent" || t.starts_with("-E") {
        "Transparent proxy mode is incompatible with action=byedpi because Prokop connects to ciadpi through SOCKS.".into()
    } else if t == "--daemon" || t.starts_with("-D") {
        "Prokop manages the ciadpi process lifecycle itself, so daemon mode is not allowed here."
            .into()
    } else if base == "--pidfile" || t.starts_with("-w") {
        "Prokop manages ciadpi pid files itself, so pidfile options are not allowed here.".into()
    } else if base == "--debug" || t.starts_with("-x") {
        let level = if matches!(t, "--debug" | "-x") {
            next
        } else {
            t.strip_prefix("--debug=").unwrap_or(&t[2..])
        };
        return (level!="0").then(||failure("ByeDPI debug output fills the router's memory through the rule log, so only --debug 0 is allowed here.",&[if base=="--debug"{"--debug"}else{"-x"}]));
    } else if matches!(t, "--help" | "--version") || t.starts_with("-h") || t.starts_with("-v") {
        "This field must start a working ciadpi strategy; help/version options exit immediately and are not allowed here.".into()
    } else {
        return None;
    };
    Some(failure(msg, &[base]))
}
fn bye(raw: &str) -> Value {
    let mut it = raw.split_ascii_whitespace().peekable();
    if it.peek().is_none() {
        return failure("ByeDPI strategy cannot be empty.", &[]);
    }
    while let Some(token) = it.next() {
        let next = it.peek().copied().unwrap_or_default();
        if let Some(error) = controlled(token, next) {
            return error;
        }
        let long = token.starts_with("--");
        let (key, value, required, flags) = if long {
            let (k, v) = token
                .split_once('=')
                .map_or((token, None), |(k, v)| (k, Some(v)));
            (k, v, LONG_VALUE_OPTIONS, LONG_FLAG_OPTIONS)
        } else if token.starts_with('-') && token.len() > 1 {
            let len = token.char_indices().nth(2).map_or(token.len(), |(n, _)| n);
            let (k, v) = token.split_at(len);
            (
                k,
                (!v.is_empty()).then_some(v),
                SHORT_VALUE_OPTIONS,
                SHORT_FLAG_OPTIONS,
            )
        } else {
            return failure(
                format!("Unexpected ByeDPI strategy argument: {token}"),
                &[token],
            );
        };
        if required.contains(&key) {
            let option = (next.starts_with("--") && next.len() > 2)
                || (next.starts_with('-')
                    && next.as_bytes().get(1).is_some_and(u8::is_ascii_alphabetic));
            if value == Some("") || value.is_none() && (next.is_empty() || option) {
                return failure(format!("ByeDPI option requires a value: {key}"), &[key]);
            }
            if value.is_none() {
                it.next();
            }
        } else if flags.contains(&key) {
            if value.is_some() {
                let compact = if long { "" } else { "compact " };
                return failure(
                    format!("ByeDPI option does not accept a {compact}value: {key}"),
                    &[key],
                );
            }
        } else {
            return failure(format!("Unknown ByeDPI option: {key}"), &[key]);
        }
    }
    success()
}
#[derive(PartialEq)]
enum Mode {
    Optional,
    Flag,
    Required,
    Unknown,
}
fn mode(second: bool, base: &str) -> Mode {
    let (opt, flag, req) = if second {
        (NFQWS2_OPTIONAL, NFQWS2_NONE, NFQWS2_REQUIRED)
    } else {
        (NFQWS_OPTIONAL, NFQWS_NONE, NFQWS_REQUIRED)
    };
    if opt.contains(&base) {
        Mode::Optional
    } else if flag.contains(&base) {
        Mode::Flag
    } else if req.contains(&base) {
        Mode::Required
    } else {
        Mode::Unknown
    }
}
fn forbidden(kind: &str, token: &str, key: &str, mode: &Mode) -> Option<String> {
    let second = kind == "nfqws2";
    let action = if second { "zapret2" } else { "zapret" };
    if matches!(token, "<HOSTLIST>" | "<HOSTLIST_NOAUTO>") {
        return Some(format!("Prokop does not expand {action} hostlist templates in per-rule strategies because sing-box already selects the resources before NFQUEUE."));
    }
    Some(match key{
        s if *mode!=Mode::Unknown&&s.starts_with("--hostlist")=>format!("Hostname-based selection inside {kind} is incompatible with the Prokop architecture because sing-box already chooses which resources enter action={action}."),
        s if *mode!=Mode::Unknown&&s.starts_with("--ipset")=>format!("IP or CIDR selection inside {kind} is incompatible with the Prokop architecture because sing-box already chooses which resources enter action={action}."),
        "--qnum"=>"The NFQUEUE number is assigned by Prokop per rule and must not be overridden in the strategy.".into(),
        "--fwmark"|"--dpi-desync-fwmark" if second=>"The nfqws2 fwmark is managed by Prokop for loop prevention and must not be overridden in the strategy.".into(),
        "--dpi-desync-fwmark"=>"The desync fwmark is managed by Prokop for loop prevention and must not be overridden in the strategy.".into(),
        "--fuzz" if second=>"nfqws2 fuzz mode disables normal interception and is incompatible with Prokop-managed action=zapret2 rules.".into(),
        "--intercept" if second&&token=="--intercept=0"=>"nfqws2 interception must stay enabled for Prokop-managed action=zapret2 rules.".into(),
        "--debug" if !matches!(token,"--debug=0"|"--debug=syslog")=>format!("{kind} debug output fills the router's memory through the rule log; only --debug=syslog or --debug=0 is allowed."),
        "--daemon"=>format!("Prokop manages the {kind} process lifecycle itself. The strategy must not daemonize {kind}."),
        "--dry-run"|"--version"=>format!("The strategy must launch a working {kind} process. {key} exits immediately and is not allowed."),
        _=>return None,
    })
}
fn nfq(kind: &str, raw: &str, legacy: &str) -> Value {
    if !matches!(kind, "nfqws" | "nfqws2") {
        return failure(
            "NFQUEUE validator accepts only nfqws or nfqws2 strategies.",
            &[kind],
        );
    }
    if kind == "nfqws" && raw == legacy {
        return success();
    }
    let label = kind.to_ascii_uppercase();
    let mut words = raw.split_ascii_whitespace().enumerate().peekable();
    while let Some((i, t)) = words.next() {
        let key = t.split_once('=').map_or(t, |p| p.0);
        let flag = mode(kind == "nfqws2", key);
        let separate = words.peek().map(|p| p.1).filter(|v| !v.starts_with("--"));
        if i == 0 && t.starts_with(['@', '$']) {
            return failure(format!("Unsupported {label} token '{t}': External {kind} config files bypass Prokop validation and queue management."),&[t]);
        }
        if let Some(reason) = forbidden(kind, t, key, &flag) {
            if let Some(v) = separate.filter(|_| t == key && flag == Mode::Required) {
                return failure(
                    format!("Unsupported {label} token '{t} {v}': {reason}"),
                    &[key, v],
                );
            }
            return failure(format!("Unsupported {label} token '{t}': {reason}"), &[key]);
        }
        if !t.starts_with("--") {
            return failure(format!("Unexpected standalone {label} token '{t}'. Use explicit flags such as --name or --name=value."),&[t]);
        }
        match flag {
            Mode::Unknown => return failure(format!("Unknown {label} flag '{t}'."), &[key]),
            Mode::Flag if t != key => {
                return failure(
                    format!("{label} flag '{key}' does not accept a value."),
                    &[key],
                )
            }
            Mode::Optional if t == key => {
                if let Some(v) = separate {
                    return failure(format!("Optional value for '{key}' must be attached as '{key}=value'. Separate tokens are ignored by {kind} here."),&[key,v]);
                }
            }
            Mode::Required if t == key => {
                if separate.is_none() {
                    return failure(format!("{label} option '{key}' requires a value."), &[key]);
                }
                words.next();
            }
            _ => (),
        }
    }
    success()
}
pub(in crate::router) fn check(provider: &str, raw: &str, legacy: &str) -> Value {
    match provider {
        "byedpi" => bye(raw),
        "zapret" => nfq("nfqws", raw, legacy),
        "zapret2" => nfq("nfqws2", raw, legacy),
        kind => nfq(kind, raw, legacy),
    }
}
pub(in crate::router) fn action(provider: &str, args: &[&str]) -> Result<u8> {
    let (mode, kind, raw, legacy) = (arg(args, 0), arg(args, 1), arg(args, 2), arg(args, 3));
    if mode == "strategy-or-default" {
        println!("{}", normalize(kind, raw));
        return Ok(0);
    }
    require(matches!(mode, "validate" | "validate-json"))?;
    let expected = match provider {
        "zapret" => Some(("Zapret", "nfqws")),
        "zapret2" => Some(("Zapret2", "nfqws2")),
        _ => None,
    };
    let result = if provider == "byedpi" {
        bye(&normalize(kind, ""))
    } else if let Some((label, want)) = expected.filter(|(_, k)| *k != kind) {
        failure(
            format!("{label} validator accepts only {want} strategies."),
            &[kind],
        )
    } else {
        nfq(kind, &normalize(raw, ""), legacy)
    };
    let valid = result.on("valid");
    if mode == "validate-json" {
        println!("{}", json_text(&result));
        if provider == "byedpi" {
            return Ok(0);
        }
    } else if !valid {
        println!("{}", result.s("message"))
    }
    Ok(u8::from(!valid))
}
