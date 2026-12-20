//! Small command-line helpers shared with component installation.
use super::*;
use std::cmp::Ordering;

pub(super) fn constants(router: &Router, args: &[&str]) -> Result<u8> {
    // This data includes the exact version substituted by the OpenWrt SDK
    // and the configured mirror. Keep one source for the shell and LuCI.
    let data = router.data("constants", json!({}))?;
    let map = data.as_object().ok_or_else(failed)?;
    match arg(args, 0) {
        "json" => println!("{}", json_text(&data)),
        "get" => println!("{}", text(&data[arg(args, 1)])),
        "shell-env" => {
            let mut keys: Vec<_> = map.keys().collect();
            keys.sort_unstable();
            for k in keys {
                println!("{k}={}", quoted(&text(&data[k])));
            }
        }
        _ => return Ok(1),
    }
    Ok(0)
}
fn split_number(s: &[u8]) -> (&[u8], &[u8]) {
    let len = s.iter().take_while(|b| b.is_ascii_digit()).count();
    let start = s[..len].iter().take_while(|&&b| b == b'0').count();
    (&s[start..len], &s[len..])
}

pub(super) fn version_compare(a: &str, b: &str) -> Ordering {
    let (mut l, mut r) = (a.as_bytes(), b.as_bytes());
    loop {
        match (l.first(), r.first()) {
            (None, None) => return Ordering::Equal,
            (Some(b'~'), Some(b'~')) => (),
            (Some(b'~'), _) => return Ordering::Less,
            (_, Some(b'~')) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let (x, xrest) = split_number(l);
                let (y, yrest) = split_number(r);
                let order = x.len().cmp(&y.len()).then_with(|| x.cmp(y));
                if order != Ordering::Equal {
                    return order;
                }
                (l, r) = (xrest, yrest);
                continue;
            }
            (x, y) if x != y => return x.cmp(&y),
            _ => (),
        }
        (l, r) = (&l[1..], &r[1..]);
    }
}

pub(super) fn helpers(_: &Router, args: &[&str]) -> Result<u8> {
    require(arg(args, 0) == "version-at-least")?;
    Ok(u8::from(
        version_compare(arg(args, 1), arg(args, 2)).is_lt(),
    ))
}
pub(super) fn record(_: &Router, args: &[&str]) -> Result<u8> {
    let raw = arg(args, 1);
    let path = arg(args, 2);
    require(arg(args, 0) == "record" && process::valid_pid(raw) && !path.is_empty())?;
    let pid = raw.parse::<u32>().map_err(|_| failed())?;
    for _ in 0..50 {
        if process::ticks(raw).is_some() {
            process::Identity::record(path, pid)?;
            return Ok(0);
        }
        if !Path::new(&format!("/proc/{raw}")).exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions_compare_whole_numbers_and_prereleases() {
        assert!(version_compare("1.10.1", "1.9.9").is_gt());
        assert!(version_compare("1.18.0~rc2", "1.18.0").is_lt());
        assert!(version_compare("1.1-r12", "1.1-r101").is_lt());
        assert!(version_compare("1.01", "1.1").is_eq());
    }
}
