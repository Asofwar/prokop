use super::*;
const HINTS: &[(&str, &str)] = &[
    ("invalid debug mode :", "--debug"),
    ("hostspell must be exactly 4 chars long", "--hostspell"),
    ("invalid ip_id mode :", "--ip-id"),
    ("invalid dup ip_id mode :", "--dup-ip-id"),
    ("dup-autottl value error", "--dup-autottl"),
    ("dup-autottl6 value error", "--dup-autottl6"),
    ("dpi-desync-autottl value error", "--dpi-desync-autottl"),
    ("dpi-desync-autottl6 value error", "--dpi-desync-autottl6"),
    ("orig-autottl value error", "--orig-autottl"),
    ("orig-autottl6 value error", "--orig-autottl6"),
    ("invalid dpi-desync mode", "--dpi-desync"),
    ("invalid desync combo :", "--dpi-desync"),
    ("invalid wssize-cutoff value", "--wssize-cutoff"),
    ("invalid synack-split value", "--synack-split"),
    ("invalid ctrack-timeouts value", "--ctrack-timeouts"),
    ("invalid ipcache-lifetime value", "--ipcache-lifetime"),
    ("dpi-desync-repeats must be within ", "--dpi-desync-repeats"),
    ("dup-repeats must be within ", "--dup"),
    ("invalid desync-cutoff value", "--dpi-desync-cutoff"),
    ("invalid desync-start value", "--dpi-desync-start"),
    ("Invalid fakedsplit mod :", "--dpi-desync-fakedsplit-mod"),
    (
        "Invalid hostfakesplit mod :",
        "--dpi-desync-hostfakesplit-mod",
    ),
    ("Invalid tcp mod :", "--dpi-desync-fake-tcp-mod"),
    ("Invalid tls mod :", "--dpi-desync-fake-tls-mod"),
    (
        "Invalid argument for dpi-desync-split-http-req",
        "--dpi-desync-split-http-req",
    ),
    (
        "Invalid argument for dpi-desync-split-tls",
        "--dpi-desync-split-tls",
    ),
    (
        "Invalid argument for dpi-desync-split-seqovl",
        "--dpi-desync-split-seqovl",
    ),
    (
        "Invalid argument for dpi-desync-hostfakesplit-midhost",
        "--dpi-desync-hostfakesplit-midhost",
    ),
    (
        "dpi-desync-ipfrag-pos-tcp must be within ",
        "--dpi-desync-ipfrag-pos-tcp",
    ),
    (
        "dpi-desync-ipfrag-pos-tcp must be multiple of 8",
        "--dpi-desync-ipfrag-pos-tcp",
    ),
    (
        "dpi-desync-ipfrag-pos-udp must be within ",
        "--dpi-desync-ipfrag-pos-udp",
    ),
    (
        "dpi-desync-ipfrag-pos-udp must be multiple of 8",
        "--dpi-desync-ipfrag-pos-udp",
    ),
    (
        "dpi-desync-ts-increment should be ",
        "--dpi-desync-ts-increment",
    ),
    (
        "dpi-desync-badseq-increment should be ",
        "--dpi-desync-badseq-increment",
    ),
    (
        "dpi-desync-badack-increment should be ",
        "--dpi-desync-badack-increment",
    ),
    ("dup-ts-increment should be ", "--dup-ts-increment"),
    ("dup-badseq-increment should be ", "--dup-badseq-increment"),
    ("dup-badack-increment should be ", "--dup-badack-increment"),
    ("bad value for --filter-l3", "--filter-l3"),
    (
        "auto hostlist fail time is not valid",
        "--hostlist-auto-fail-time",
    ),
    (
        "auto hostlist fail threshold must be within 1..20",
        "--hostlist-auto-fail-threshold",
    ),
    (
        "auto hostlist fail threshold must be within 2..10",
        "--hostlist-auto-retrans-threshold",
    ),
    (
        "dpi-desync-udplen-increment must be integer within ",
        "--dpi-desync-udplen-increment",
    ),
];
const SUMMARY: &[&str] = &[
    "unrecognized option:",
    "option requires an argument:",
    "option does not take an argument:",
    "must be ",
    "fooling allowed values",
    "incompatible",
    "only one ",
    "No such file",
    "not found",
    "cannot ",
    "failed to ",
    "unable to ",
    "should be ",
    "Too much splits",
    "out of memory",
    "not supported",
    "value error",
];
const VALUES: &[&str] = &[
    "Invalid port filter :",
    "Invalid l7 filter :",
    "invalid debug mode :",
    "invalid ip_id mode :",
    "Invalid fakedsplit mod :",
    "Invalid hostfakesplit mod :",
    "Invalid tcp mod :",
    "Invalid tls mod :",
    "invalid dup ip_id mode :",
];

fn strip<'a>(line: &'a str, bin: &str) -> &'a str {
    let prefix = format!("{bin}:");
    let marker = format!("/{prefix}");
    line.rsplit_once(&marker)
        .map(|(_, tail)| tail)
        .or_else(|| line.strip_prefix(&prefix))
        .map_or(line, str::trim_start)
}
pub(in crate::router) fn summary<'a>(data: &'a str, bin: &str) -> Option<&'a str> {
    let mut fallback = None;
    for raw in data.lines() {
        let line = raw.trim_end_matches('\r');
        if SUMMARY.iter().any(|s| line.contains(s))
            || line.contains("Invalid ")
            || line.contains("invalid ")
            || line
                .split("bad ")
                .skip(1)
                .any(|tail| !tail.is_empty() && !tail.starts_with(' '))
        {
            return Some(strip(line, bin));
        }
        if fallback.is_none()
            && !line.trim().is_empty()
            && !line.starts_with("github version ")
            && !line.starts_with("Running as UID=")
            && line != "command line parameters verified"
            && !line.strip_prefix("we have ").is_some_and(|s| {
                s.trim_start_matches(|v: char| v.is_ascii_digit())
                    .starts_with(" user defined desync profile")
            })
        {
            fallback = Some(strip(line, bin))
        }
    }
    fallback
}
fn option(s: &str) -> Option<String> {
    if let Some(token) = s
        .match_indices("--")
        .map(|(i, _)| &s[i + 2..])
        .find(|tail| {
            tail.as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
        })
    {
        return Some(format!(
            "--{}",
            token
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                .next()?
        ));
    }
    for word in [
        "unrecognized option:",
        "option requires an argument:",
        "option does not take an argument:",
    ] {
        if let Some((_, tail)) = s.split_once(word) {
            let key = tail.split_ascii_whitespace().next()?;
            return Some(format!(
                "--{}",
                if word == "unrecognized option:" {
                    key.trim_start_matches('-')
                } else {
                    key
                }
            ));
        }
    }
    HINTS
        .iter()
        .find(|(key, _)| s.contains(key))
        .map(|(_, v)| v.to_string())
}
fn value(s: &str) -> Option<&str> {
    if !VALUES.iter().any(|v| s.contains(v)) {
        return None;
    }
    s.rsplit_once(':')?.1.split_ascii_whitespace().next()
}
pub(in crate::router) fn needles(s: &str) -> Vec<String> {
    option(s)
        .into_iter()
        .chain(value(s).map(String::from))
        .collect()
}
pub(in crate::router) fn action(_: &Router, args: &[&str]) -> Result<u8> {
    let (mode, a, b, c) = (arg(args, 0), arg(args, 1), arg(args, 2), arg(args, 3));
    match mode {
        "summary" => {
            if let Some(s) = summary(&input(), field_or(args, 1, "nfqws")) {
                println!("{s}")
            }
        }
        "value-hint" => {
            if let Some(s) = value(a) {
                println!("{s}")
            }
        }
        "option-hint" => {
            if let Some(s) = option(a) {
                println!("{s}")
            }
        }
        "needles" => {
            for n in needles(a) {
                println!("{n}")
            }
        }
        "nft-queue-overlap" => require(status::overlaps(
            io::stdin().lock(),
            a,
            decimal(b).unwrap_or(0),
            decimal(c).unwrap_or(0),
        ))?,
        "rewrite-legacy-runtime-path" => {
            let raw = input();
            if a.is_empty() {
                print!("{raw}")
            } else {
                print!("{}", raw.replace(a, b))
            }
        }
        "stdin-contains" => require(input().contains(a))?,
        "ps-matching-pids" => {
            for line in input().lines() {
                if !a.is_empty()
                    && line.contains(a)
                    && !line.contains("grep")
                    && !line.contains("ps-matching-pids")
                {
                    if let Some(pid) = line.split_ascii_whitespace().next() {
                        println!("{pid}")
                    }
                }
            }
        }
        _ => return Ok(1),
    }
    Ok(0)
}
