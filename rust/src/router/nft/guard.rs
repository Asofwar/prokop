//! Guards own a short-lived nft transaction independent of the staged
//! ruleset. Adopt a leftover DPI guard only after matching its full shape.
use super::*;
const CHAIN: &str = "prokop_transition_guard";

pub(super) fn table_present(table: &str) -> bool {
    quiet("nft", &["list", "table", "inet", table])
}

fn batch(path: &str, check: bool) -> bool {
    if check {
        run("nft", &["-c", "-f", path])
    } else {
        run("nft", &["-f", path])
    }
}

pub(super) fn candidate(path: &str, check: bool) -> bool {
    fs::metadata(path).is_ok_and(|info| info.len() > 0)
        && env_or("PROKOP_NFT_CANDIDATE_FAIL_PHASE", "") != if check { "check" } else { "apply" }
        && batch(path, check)
}

fn change(data: String) -> bool {
    let file = output("mktemp", &[]);
    let path = file.trim();
    if path.is_empty() {
        return false;
    }
    let ok = checked_file(path, &data).is_ok()
        && read(path) == data
        && batch(path, true)
        && batch(path, false);
    let _ = fs::remove_file(path);
    ok
}

pub(super) fn valid_name(table: &str) -> bool {
    table
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
        && table
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
pub(super) fn transition(table: &str, mark: &str, remove: bool) -> bool {
    if !valid_name(table) || (!remove && num(mark).is_none()) {
        return false;
    }
    if quiet("nft", &["list", "chain", "inet", table, CHAIN]) != remove {
        return remove;
    }
    if remove {
        change(format!("delete chain inet {table} {CHAIN}\n"))
    } else {
        change(format!("add chain inet {table} {CHAIN} {{ type filter hook prerouting priority -101; policy accept; }}\nadd rule inet {table} {CHAIN} meta mark & {mark} == {mark} counter drop\n"))
    }
}

fn protected_marks() -> Option<[u32; 2]> {
    let get = |kind| {
        providers::mark(kind, 0)
            .ok()
            .map(|n| n & 0xff000000)
            .filter(|n| *n != 0)
    };
    let (first, second) = (get("zapret")?, get("zapret2")?);
    (first != second).then_some([first, second])
}

fn dpi(table: &str, remove: bool) -> bool {
    if !valid_name(table) {
        return false;
    }
    if table_present(table) != remove {
        return remove;
    }
    if remove {
        change(format!("delete table inet {table}\n"))
    } else {
        let Some([a, b]) = protected_marks() else {
            return false;
        };
        change(format!("add table inet {table}\nadd chain inet {table} output {{ type filter hook output priority -149; policy accept; }}\nadd rule inet {table} output meta mark & 0xff000000 == 0x{a:08x} drop\nadd rule inet {table} output meta mark & 0xff000000 == 0x{b:08x} drop\n"))
    }
}

fn only(v: &Value) -> Option<(&str, &Value)> {
    let map = v.as_object()?;
    if map.len() != 1 {
        return None;
    }
    map.iter().next().map(|(k, v)| (k.as_str(), v))
}

fn guard_mark(rule: &Value) -> Option<u32> {
    let [first, last] = rule.items("expr") else {
        return None;
    };
    if only(last)?.0 != "drop" {
        return None;
    }
    let ("match", test) = only(first)? else {
        return None;
    };
    if test["op"] != "==" {
        return None;
    }
    let left = &test["left"];
    let right = &test["right"];
    let number = if let Some(("prefix", prefix)) = only(right) {
        let ("meta", meta) = only(left)? else {
            return None;
        };
        if meta["key"] != "mark" || prefix["len"] != 8 {
            return None;
        }
        prefix["addr"].as_u64()?
    } else {
        let [op, mask] = left.items("&") else {
            return None;
        };
        if op["meta"]["key"] != "mark" || mask.as_u64() != Some(0xff000000) {
            return None;
        }
        right.as_u64()?
    };
    number.try_into().ok()
}

fn valid(v: &Value, table: &str) -> bool {
    let Some(expected) = protected_marks() else {
        return false;
    };
    let (mut tables, mut chains, mut marks) = (0, 0, Vec::new());
    for item in v.items("nftables") {
        let Some((kind, obj)) = only(item) else {
            return false;
        };
        if kind == "metainfo" {
            continue;
        }
        if obj["family"] != "inet" {
            return false;
        }
        match kind {
            "table" if obj["name"] == table => tables += 1,
            "chain"
                if obj["table"] == table
                    && obj["name"] == "output"
                    && obj["type"] == "filter"
                    && obj["hook"] == "output"
                    && obj["prio"] == -149
                    && obj["policy"] == "accept" =>
            {
                chains += 1
            }
            "rule" if obj["table"] == table && obj["chain"] == "output" => {
                let Some(mark) = guard_mark(obj) else {
                    return false;
                };
                if !expected.contains(&mark) || marks.contains(&mark) {
                    return false;
                }
                marks.push(mark);
            }
            _ => return false,
        }
    }
    tables == 1 && chains == 1 && marks.len() == expected.len()
}

fn state(table: &str) -> &'static str {
    if !valid_name(table) {
        return "invalid";
    }
    if !table_present(table) {
        return "absent";
    }
    let text =
        capture(command("nft", &["-j", "list", "table", "inet", table]).stderr(Stdio::inherit()))
            .unwrap_or_default();
    if serde_json::from_str(&text).is_ok_and(|v| valid(&v, table)) {
        "valid"
    } else {
        "invalid"
    }
}

fn dpi_table(name: &str) -> String {
    format!("{name}DpiGuard")
}
pub(in crate::router) fn dpi_state(name: &str) -> &'static str {
    state(&dpi_table(name))
}
pub(super) fn action(mode: &str, name: &str) -> bool {
    let table = &dpi_table(name);
    match mode {
        "dpi-transition-guard-state" => {
            println!("{}", state(table));
            true
        }
        "install-dpi-transition-guard" => dpi(table, false),
        "remove-dpi-transition-guard" => dpi(table, true),
        "ensure-dpi-transition-guard" => match state(table) {
            "valid" => true,
            "absent" if dpi(table, false) => {
                if state(table) == "valid" {
                    true
                } else {
                    dpi(table, true);
                    false
                }
            }
            _ => false,
        },
        _ => false,
    }
}
