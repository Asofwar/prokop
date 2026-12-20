use super::*;

pub(in crate::router) fn group(rule: &str, name: &str) -> String {
    out_tag(&if name == "urltest" {
        format!("{rule}-urltest")
    } else {
        format!("{rule}-urltest-{name}")
    })
}
// Dashboard overrides from older releases use ucode int(value, 10).
// Validation, warnings and the generated JSON must agree on its prefix.
pub(in crate::router) fn tolerance(value: &str) -> Option<i64> {
    let v = value.trim_ascii_start();
    let sign = usize::from(v.starts_with(['-', '+']));
    let end = sign
        + v.as_bytes()[sign..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
    v[..end].parse().ok()
}

pub(super) fn valid_duration(v: &str) -> bool {
    let end = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
    end > 0 && !v.starts_with('0') && matches!(&v[end..], "ms" | "s" | "m" | "h" | "d")
}
pub(in crate::router) fn valid_url(v: &str) -> bool {
    v.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
    }) && !v.chars().any(|c| c.is_control() || c.is_whitespace())
        && !generator::dns::host(v).is_empty()
}

pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let (mode, rule, tag) = (arg(args, 0), arg(args, 1), arg(args, 2));
    let package = uci::package();
    let mut store = router.cursor()?;
    let overrides = store.ask(json!(["section_objects", package, "urltest_override"]))?;
    let previous = values(&overrides)
        .iter()
        .find(|s| s["rule"] == rule && s["tag"] == tag)
        .map(|s| format!("{package}.{}", s.s(".name")));
    if mode == "reset" {
        if let Some(path) = previous {
            require(store.delete(&path)? && store.check(json!(["commit", package]))?)?
        }
        return Ok(0);
    }
    let (url, interval, idle, interrupt) = (arg(args, 3), arg(args, 4), arg(args, 6), arg(args, 7));
    require(
        mode == "save"
            && !rule.is_empty()
            && !tag.is_empty()
            && valid_url(url)
            && valid_duration(interval)
            && valid_duration(idle)
            && matches!(interrupt, "0" | "1"),
    )?;
    let tolerance = decimal(arg(args, 5))
        .filter(|n| *n <= 65535)
        .ok_or_else(failed)?;
    let sources = store.ask(json!(["section_objects", package, "urltest"]))?;
    let source = values(&sources).iter().find(|s| {
        s["section"] == rule && !s.s(".name").is_empty() && group(rule, &s.s(".name")) == tag
    });
    let path = if let Some(row) = source {
        require(tolerance <= 10000)?;
        format!("{package}.{}", row.s(".name"))
    } else {
        let path = if let Some(path) = &previous {
            path.clone()
        } else {
            let id = text(&store.ask(json!(["add", package, "urltest_override"]))?);
            require(!id.is_empty())?;
            format!("{package}.{id}")
        };
        require(
            store.set(&format!("{path}.rule"), rule)? && store.set(&format!("{path}.tag"), tag)?,
        )?;
        path
    };
    for (k, v) in [
        ("testing_url", url),
        ("check_interval", interval),
        ("tolerance", &tolerance.to_string()),
        ("idle_timeout", idle),
        ("interrupt_exist_connections", interrupt),
    ] {
        require(store.set(&format!("{path}.{k}"), v)?)?
    }
    if let Some(path) = previous.filter(|_| source.is_some()) {
        require(store.delete(&path)?)?
    }
    require(store.check(json!(["commit", package]))?)?;
    Ok(0)
}
