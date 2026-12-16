//! Match config/domain.uc, including its non-transitional case folding.
include!(concat!(env!("OUT_DIR"), "/fold.rs"));

fn fold(c: char) -> u32 {
    if c.is_ascii() {
        return c.to_ascii_lowercase() as u32;
    }
    let cp = c as i32;
    let i = RANGES.partition_point(|r| r[0] <= cp);
    if i != 0 {
        let [first, last, delta, step] = RANGES[i - 1];
        if cp <= last && (cp - first) % step == 0 {
            return (cp + delta) as u32;
        }
    }
    c as u32
}

fn invisible(cp: u32) -> bool {
    matches!(cp,0xad | 0x34f | 0x180b..=0x180f | 0x200b..=0x200f |
        0x202a..=0x202e | 0x2060..=0x2064 | 0xfe00..=0xfe0f | 0xfeff)
}

fn digit(d: u32) -> char {
    b"abcdefghijklmnopqrstuvwxyz0123456789"[d as usize] as char
}

// RFC 3492. The caller bounds each label to 63 code points, so even
// (max code point + 1) * (label length + 1) fits in u32.
fn encode(label: &str) -> Option<String> {
    let mut points = Vec::new();
    let mut out = String::from("xn--");
    for c in label.chars() {
        if c == '\u{130}' {
            points.extend([0x69, 0x307]);
            out.push('i');
        } else {
            let cp = fold(c);
            if invisible(cp) {
                return None;
            }
            if cp < 128 {
                let b = cp as u8;
                if !b.is_ascii_alphanumeric() && b != b'-' {
                    return None;
                }
                out.push(b as char);
            }
            points.push(cp);
        }
        if points.len() > 63 {
            return None;
        }
    }
    let basic = (out.len() - 4) as u32;
    let count = points.len() as u32;
    if basic == count && !out[4..].starts_with('-') && !out.ends_with('-') {
        return Some(out.split_off(4));
    }
    if basic != 0 && basic < count {
        out.push('-');
    }
    let (mut n, mut delta, mut bias, mut handled) = (128, 0, 72, basic);
    while handled < count {
        let m = *points.iter().filter(|&&v| v >= n).min()?;
        delta += (m - n) * (handled + 1);
        n = m;
        for &cp in &points {
            if cp < n {
                delta += 1;
            }
            if cp != n {
                continue;
            }
            let mut q = delta;
            let mut k = 36_u32;
            loop {
                let t = k.saturating_sub(bias).clamp(1, 26);
                if q < t {
                    break;
                }
                out.push(digit(t + (q - t) % (36 - t)));
                q = (q - t) / (36 - t);
                k += 36;
            }
            out.push(digit(q));
            let mut d = delta / if handled == basic { 700 } else { 2 };
            d += d / (handled + 1);
            bias = 0;
            while d > 455 {
                d /= 35;
                bias += 36;
            }
            bias += 36 * d / (d + 38);
            delta = 0;
            handled += 1;
        }
        delta += 1;
        n += 1;
    }
    (out.len() <= 63 && !out.ends_with('-')).then_some(out)
}

pub(super) fn suffix(s: &str) -> Option<String> {
    let bare = s.strip_prefix('.').unwrap_or(s);
    let mut result = String::with_capacity(s.len().min(254));
    for label in bare.split('.') {
        if label.is_empty() || label.len() > 4 * 63 {
            return None;
        }
        if !result.is_empty() || bare.len() != s.len() {
            result.push('.');
        }
        if label.is_ascii() && !label.starts_with('-') {
            if label.len() > 63
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return None;
            }
            result.extend(label.bytes().map(|b| b.to_ascii_lowercase() as char));
        } else {
            result.push_str(&encode(label)?);
        }
        if result.len() > 253 + (s.len() - bare.len()) {
            return None;
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_before_encoding() {
        for (input, expected) in [
            (".ПРИМЕР.РФ", ".xn--e1afmkfd.xn--p1ai"),
            ("AÄЬZ", "xn--az-via206a"),
            ("İ", "xn--i-9bb"),
            ("K", "k"),
            ("ẞ", "xn--zca"),
            ("Σςσ", "xn--3xabb"),
            ("-Test", "xn---test"),
            ("😀", "xn--e28h"),
        ] {
            assert_eq!(suffix(input).as_deref(), Some(expected));
        }
    }

    #[test]
    fn reject_hidden_characters_and_oversize_labels() {
        for s in [
            ".",
            "a..b",
            "ab-",
            "a.test.",
            "a\"b",
            "x\\y",
            "т\u{200b}ест",
            "a_Ё",
            "-",
        ] {
            assert_eq!(suffix(s), None);
        }
        assert!(suffix(&"a".repeat(63)).is_some());
        assert!(suffix(&"a".repeat(64)).is_none());
        assert!(suffix(&"й".repeat(60)).is_none());
        let name = format!(
            ".{}{}",
            "a".repeat(61),
            format!(".{}", "b".repeat(63)).repeat(3)
        );
        assert_eq!(suffix(&name).as_ref(), Some(&name));
        assert!(suffix(&format!(".a{}", &name[1..])).is_none());
    }
}
