//! Host-only double of sing-box's rule-set command. Real SRS tests supply
//! the actual binary. Synthetic files contain a four byte header and JSON.
use super::*;
use std::{io::Write, net::IpAddr, time::Duration};

pub(super) fn record(path: &str, source: Option<&&str>) -> Result<()> {
    let data = fs::read(source.copied().unwrap_or(path))?;
    let json = if source.is_none() {
        data.strip_prefix(b"SRS\n").ok_or_else(failed)?
    } else {
        &data
    };
    let shape = ruleset_cache::shape::test_shape(json).ok_or_else(failed)?;
    let sig = ruleset_cache::files::signature(Path::new(path)).ok_or_else(failed)?;
    fs::write(format!("{path}.validated"), format!("{sig}\n{shape}\n"))?;
    Ok(())
}

fn cidr(addr: IpAddr, text: &str) -> bool {
    let (network, prefix) = text
        .split_once('/')
        .map_or((text, None), |(n, p)| (n, Some(p)));
    let (different, size) = match (addr, network.parse::<IpAddr>()) {
        (IpAddr::V4(x), Ok(IpAddr::V4(y))) => (u128::from(u32::from(x) ^ u32::from(y)), 32),
        (IpAddr::V6(x), Ok(IpAddr::V6(y))) => (u128::from(x) ^ u128::from(y), 128),
        _ => return false,
    };
    let Ok(bits) = prefix.map_or(Ok(size), str::parse::<u32>) else {
        return false;
    };
    bits <= size && different.checked_shr(size - bits).unwrap_or(0) == 0
}

#[derive(Default)]
struct State {
    address: bool,
    port: bool,
}
fn hit(rule: &Value, needle: &str, ip: Option<IpAddr>, state: &mut State) -> bool {
    let invert = rule["invert"] == true;
    if rule["type"] == "logical" {
        let any = rule["mode"] == "or";
        for child in rule.items("rules") {
            *state = State::default();
            if hit(child, needle, ip, state) == any {
                return any != invert;
            }
        }
        return any == invert;
    }
    let mut address = false;
    let mut port = false;
    let mut other = false;
    for (key, items) in rule.as_object().into_iter().flatten() {
        match key.as_str() {
            "type" | "invert" => continue,
            "port" | "port_range" => {
                port = true;
                state.port |=
                    key == "port" && routing::list(items).iter().any(|n| n == 0 || n == "0");
            }
            "domain" | "domain_suffix" | "domain_keyword" | "domain_regex" | "ip_cidr" => {
                address = true;
                state.address |= routing::list(items)
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|v| match (key.as_str(), ip) {
                        ("ip_cidr", Some(addr)) => cidr(addr, v),
                        ("domain", None) => needle == v,
                        ("domain_keyword", None) => needle.contains(v),
                        ("domain_regex", None) => {
                            regex_lite::Regex::new(v).is_ok_and(|r| r.is_match(needle))
                        }
                        ("domain_suffix", None) => {
                            let suffix = v.strip_prefix('.').unwrap_or(v);
                            (!v.starts_with('.') && needle == suffix)
                                || needle
                                    .strip_suffix(suffix)
                                    .is_some_and(|s| s.len() > 1 && s.ends_with('.'))
                        }
                        _ => false,
                    });
            }
            _ => other = true,
        }
    }
    if !address && !port && !other {
        return true;
    }
    (!other && (!address || state.address) && (!port || state.port)) != invert
}

pub(super) fn command(args: &[&str]) -> Result<u8> {
    if let Ok(path) = env::var("RULESET_STUB_CALLS") {
        let mut file = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)?;
        writeln!(file, "{}", args.join(" "))?;
    }
    let ["rule-set", op, rest @ ..] = args else {
        return Err(failed());
    };
    let mut params = rest.iter().copied();
    let mut positional = Vec::new();
    let mut format = "source";
    let mut output = None;
    while let Some(p) = params.next() {
        match p {
            "-f" | "--format" => format = params.next().ok_or_else(failed)?,
            "-o" | "--output" => output = params.next(),
            _ if p.starts_with('-') => return Err(failed()),
            _ => positional.push(p),
        }
    }
    let path = *positional.first().ok_or_else(failed)?;
    let data = fs::read(path).map_err(|_| {
        Failure(
            1,
            format!("FATAL[0000] read rule-set: open {path}: no such file or directory"),
        )
    })?;
    let bytes = if format == "binary" || *op == "decompile" {
        data.strip_prefix(b"SRS\n")
            .ok_or_else(|| Failure(1, "FATAL[0000] invalid sing-box rule-set file".into()))?
    } else {
        require(format == "source")?;
        &data
    };
    let list: Value = serde_json::from_slice(bytes).unwrap_or_default();
    let rules = list["rules"]
        .as_array()
        .ok_or_else(|| Failure(1, "FATAL[0000] decode rule-set: invalid JSON".into()))?;
    if *op == "decompile" {
        let dest = output.map_or_else(
            || format!("{}.json", path.strip_suffix(".srs").unwrap_or(path)),
            str::to_owned,
        );
        fs::write(dest, bytes)?;
        return Ok(0);
    }
    require(*op == "match" && positional.len() == 2)?;
    let value = positional[1];
    if env::var("RULESET_STUB_HANG").as_deref() == Ok(value) {
        loop {
            std::thread::sleep(Duration::from_secs(1))
        }
    }
    if let Ok(delay) = env::var("RULESET_STUB_DELAY_MS") {
        std::thread::sleep(Duration::from_millis(delay.parse().unwrap_or_default()));
    }
    if let Ok(noise) = env::var("RULESET_STUB_NOISE") {
        eprintln!("{noise}")
    }
    let ip = value.parse().ok();
    let host = value.to_ascii_lowercase();
    let mut state = State::default();
    let shared = env::var("RULESET_STUB_SHARED_STATE").as_deref() == Ok("1");
    for (i, rule) in rules.iter().enumerate() {
        if !shared {
            state = State::default();
        }
        if hit(rule, &host, ip, &mut state) {
            eprintln!("match rules.[{i}]: {rule}")
        }
    }
    Ok(0)
}

pub(super) fn steps(router: &Router, uci: &str, spec: &str) -> Result<u8> {
    let c = read_json(spec);
    let sections = routing::config::parse(&fs::read_to_string(uci)?);
    let mut resolver = routing::Resolver::default();
    let catalog = autotune::catalog::Catalog::load(router)?;
    let calls = env::var("RULESET_STUB_CALLS").map_err(|_| failed())?;
    let count = || {
        read(&calls)
            .lines()
            .filter(|s| s.starts_with("rule-set match "))
            .count()
    };
    if let Some(limit) = c["limit"].as_u64() {
        resolver.limit(limit)
    }
    let config = json!({"route":{"final":"direct-out","rule_set":c["rule_set"],"rules":c["rules"]},"outbounds":[
        {"type":"direct","tag":"direct-out"},{"type":"vless","tag":"main-out"},{"type":"direct","tag":"youtube-out","routing_mark":16777217}]});
    for step in c.items("steps") {
        let edit = &step["rewrite"];
        if let Some(path) = edit["path"].as_str() {
            fs::write(path, edit.s("text"))?;
            record(path, None)?;
        }
        let before = count();
        let target = routing::Target::tls(&step.s("host"), "198.18.0.9");
        let got = resolver.resolve(&config, &sections, &target, &catalog);
        println!(
            "{} {} {} {}",
            got.s("status"),
            got["route_rule"],
            got["section"].as_str().unwrap_or("null"),
            count() - before
        );
    }
    Ok(0)
}
