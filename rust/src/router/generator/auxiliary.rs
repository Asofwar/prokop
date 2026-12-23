//! Small filters from the public generator CLI, also used by service probes.
use super::*;
use regex_lite::Regex;

fn filter(args: &[&str]) -> Value {
    let [mode, paths @ ..] = args else {
        return json!([]);
    };
    let input: Vec<_> = paths.iter().take(6).map(read_json).collect();
    let [tags, names, countries, names_filter, regex, country_filter] = &input[..] else {
        return json!([]);
    };
    let out: Vec<_> = values(tags)
        .iter()
        .filter(|&tag| {
            let name = &names[text(tag)];
            let country = countries.s(&text(tag)).to_ascii_uppercase();
            let hit = values(names_filter).contains(tag)
                || (!text(name).is_empty() && values(names_filter).contains(name))
                || (!country.is_empty()
                    && values(country_filter).contains(&Value::String(country)))
                || values(regex).contains(tag);
            matches!((*mode, hit), ("include", true) | ("exclude", false))
        })
        .cloned()
        .collect();
    out.into()
}

pub(super) fn run(args: &[&str]) -> Result<u8> {
    let mode = arg(args, 0);
    let parameter = arg(args, 1);
    match mode {
        "vless-encryption-error" => println!(
            "{}",
            compat::encryption_error(parameter, &compat::Version::new(arg(args, 2), "1"))
        ),
        "urltest-filter" => println!("{}", json_text(&filter(&args[1..]))),
        "csv-to-json-array" => {
            let items: Vec<_> = if parameter.is_empty() {
                vec![]
            } else {
                parameter.split(',').collect()
            };
            println!("{}", json!(items));
        }
        _ => return stdin_filter(mode, parameter),
    }
    Ok(0)
}

fn stdin_filter(mode: &str, parameter: &str) -> Result<u8> {
    let input = io::read_to_string(io::stdin())?;
    let parsed = || serde_json::from_str::<Value>(&input).unwrap_or_default();
    let first = || {
        input
            .lines()
            .next()
            .unwrap_or_default()
            .split_ascii_whitespace()
            .next()
    };
    let emit = |value: Option<&str>| {
        if let Some(s) = value {
            println!("{s}");
        }
    };
    match mode {
        "stdin-length" | "object-nonempty" => {
            let len = match parsed() {
                Value::Array(a) => a.len(),
                Value::Object(o) => o.len(),
                _ => 0,
            };
            if mode == "object-nonempty" {
                return Ok(u8::from(len == 0));
            }
            println!("{len}");
        }
        "stdin-contains" => return Ok(u8::from(!input.contains(parameter))),
        "stdin-regex-matches" => {
            return Ok(u8::from(
                parameter.is_empty() || !Regex::new(parameter).is_ok_and(|re| re.is_match(&input)),
            ))
        }
        "array-append-string" => {
            let mut output = parsed();
            array(&mut output).push(parameter.into());
            println!("{}", json_text(&output));
        }
        "normalized-country-list" => {
            let out: Vec<_> = strings(&parsed())
                .into_iter()
                .filter(|s| s.len() == 2)
                .map(|s| s.to_ascii_uppercase())
                .collect();
            println!("{}", json_text(&json!(out)));
        }
        "stdin-first-field" => emit(first()),
        "ip-addr-first-inet4" => emit(input.lines().find_map(|line| {
            let mut words = line.split_ascii_whitespace();
            if words.next()? != "inet" {
                return None;
            }
            words.next()?.split('/').next()
        })),
        "stdin-first-dns-a-address"
        | "stdin-first-dns-aaaa-address"
        | "stdin-first-nslookup-address" => {
            let expression = match mode {
                "stdin-first-dns-a-address" => r"^([0-9]+\.[0-9]+\.[0-9]+\.[0-9]+)$",
                "stdin-first-dns-aaaa-address" => r"^([0-9A-Fa-f:]+)$",
                _ => r"^Address[ \t]*[0-9]*:[ \t]*([0-9]+\.[0-9]+\.[0-9]+\.[0-9]+|[0-9A-Fa-f:]+)$",
            };
            let re = Regex::new(expression).map_err(|_| invalid("address filter"))?;
            emit(
                input
                    .lines()
                    .find_map(|line| Some(re.captures(line)?.get(1)?.as_str())),
            );
        }
        _ => {
            return Err(Failure(
                1,
                "Usage: singbox/generator <operation> ...".into(),
            ))
        }
    }
    Ok(0)
}
