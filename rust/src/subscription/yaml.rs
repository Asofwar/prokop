//! The Clash proxies subset. Keep scalars textual (passwords, 0-prefixed
//! short IDs), and ignore unrelated YAML sections and unknown nested keys.
use crate::links::WS;
use std::collections::HashMap;

pub(super) type Record = HashMap<String, String>;

pub(super) fn header(line: &str) -> bool {
    line.trim_matches(WS)
        .strip_prefix("proxies:")
        .is_some_and(|tail| tail.is_empty() || tail.trim_start_matches(WS).starts_with('#'))
}

fn unescape(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            result.push(c);
            continue;
        }
        let Some(code) = chars.next() else {
            result.push('\\');
            break;
        };
        let escaped = match code {
            '0' => '\0',
            'a' => '\x07',
            'b' => '\x08',
            't' => '\t',
            'n' => '\n',
            'v' => '\x0b',
            'f' => '\x0c',
            'r' => '\r',
            'e' => '\x1b',
            'N' => '\u{85}',
            '_' => '\u{a0}',
            '"' | ' ' | '/' | '\\' => code,
            _ => {
                let len = match code {
                    'x' => 2,
                    'u' => 4,
                    'U' => 8,
                    _ => 0,
                };
                let decoded = chars
                    .as_str()
                    .get(..len)
                    .filter(|s| s.bytes().all(|c| c.is_ascii_hexdigit()))
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                    .and_then(char::from_u32);
                if let Some(c) = decoded {
                    chars = chars.as_str()[len..].chars();
                    c
                } else {
                    result.push('\\');
                    code
                }
            }
        };
        result.push(escaped);
    }
    result
}

fn scalar(s: &str) -> String {
    let s = s.trim_matches(WS);
    if let Some(inner) = s.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        unescape(inner)
    } else if let Some(inner) = s.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        inner.replace("''", "'")
    } else {
        s.into()
    }
}

// Positions of unquoted separators. An apostrophe within a plain scalar
// never opens a quote. '#' starts a comment only after whitespace.
fn positions(s: &str, delimiter: u8) -> impl Iterator<Item = usize> + '_ {
    let bytes = s.as_bytes();
    let (mut quote, mut depth, mut escaped) = (0u8, 0i32, false);
    bytes.iter().copied().enumerate().filter_map(move |(i, c)| {
        let previous = if i == 0 { b' ' } else { bytes[i - 1] };
        if escaped {
            escaped = false;
        } else if quote != 0 {
            if (quote == b'"' && c == b'\\')
                || (quote == b'\'' && c == quote && bytes.get(i + 1) == Some(&quote))
            {
                escaped = true;
            } else if c == quote {
                quote = 0;
            }
        } else if matches!(c, b'"' | b'\'') && b" \t:,{[".contains(&previous) {
            quote = c;
        } else if c == delimiter {
            if (delimiter == b'#' && matches!(previous, b' ' | b'\t'))
                || (delimiter != b'#' && depth == 0)
            {
                return Some(i);
            }
        } else if matches!(c, b'{' | b'[') {
            depth += 1;
        } else if matches!(c, b'}' | b']') {
            depth -= 1;
        }
        None
    })
}

fn parts(s: &str) -> impl Iterator<Item = &str> {
    let mut start = 0;
    positions(s, b',').chain([s.len()]).map(move |end| {
        let item = &s[start..end];
        start = end + 1;
        item.trim_matches(WS)
    })
}

pub(super) fn list(value: &str) -> Vec<String> {
    let s = value.trim_matches(WS);
    let inner = s
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .unwrap_or(s);
    parts(inner).map(scalar).filter(|v| !v.is_empty()).collect()
}

fn assign(record: &mut Record, key: String, value: &str, depth: u8) {
    if value.starts_with('{') && value.ends_with('}') {
        // The deepest supported field is ws-opts.headers.Host.
        if depth < 3 {
            map(record, value, &format!("{key}."), depth + 1);
        }
    } else if !key.is_empty() {
        record.insert(key, scalar(value));
    }
}

fn map(record: &mut Record, value: &str, prefix: &str, depth: u8) {
    let value = value.trim_matches(WS);
    let value = value.strip_prefix('{').unwrap_or(value);
    for part in parts(value.strip_suffix('}').unwrap_or(value)) {
        if let Some(i) = positions(part, b':').next() {
            let key = format!("{prefix}{}", scalar(&part[..i]));
            assign(record, key, part[i + 1..].trim_matches(WS), depth);
        }
    }
}

#[derive(Default)]
struct Block {
    fields: Record,
    context: String,
    indent: usize,
}

impl Block {
    fn parse(&mut self, line: &str) {
        let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
        let end = positions(line, b'#').next().unwrap_or(line.len());
        let Some((key, value)) = line[..end].split_once(':') else {
            return;
        };
        if indent <= self.indent {
            self.context.clear();
        }
        let key = scalar(key);
        let full = if self.context.is_empty() {
            key.clone()
        } else {
            format!("{}.{key}", self.context)
        };
        let value = value.trim_matches(WS);
        if !value.is_empty() {
            assign(&mut self.fields, full, value, 0);
        } else if matches!(
            key.as_str(),
            "ws-opts" | "grpc-opts" | "reality-opts" | "obfs-opts" | "h2-opts" | "headers"
        ) {
            self.context = full;
            self.indent = indent;
        }
    }
}

pub(super) fn records(data: &str) -> Vec<Record> {
    let mut result = Vec::new();
    let mut block = Block::default();
    let mut proxies = false;
    let mut flush = |block: &mut Block| {
        if !block.fields.is_empty() {
            result.push(std::mem::take(block).fields);
        }
    };
    for line in data.lines() {
        if header(line) {
            flush(&mut block);
            proxies = true;
        } else if proxies {
            if !line.is_empty()
                && !line.starts_with([' ', '\t'])
                && !line.starts_with("- ")
                && !line.starts_with("-\t")
            {
                flush(&mut block);
                proxies = false;
            } else if let Some(rest) = line.trim_start_matches([' ', '\t']).strip_prefix('-') {
                flush(&mut block);
                let rest = rest.trim_start_matches([' ', '\t']);
                if rest.starts_with('{') {
                    map(&mut block.fields, rest, "", 0);
                    flush(&mut block);
                } else {
                    block.parse(rest);
                }
            } else if !block.fields.is_empty() {
                block.parse(line);
            }
        }
    }
    flush(&mut block);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_yaml_passwords_and_comments() {
        let items = records(
            r#"proxies:
  - { name: "A, \u0411", password: 'it''s:#', ws-opts: {headers: {Host: "a,b:c"}} }
  - name: plain # provider
    password: p'q#1 # ok
    reality-opts:
      short-id: 0001
other:
  - name: ignore
"#,
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["name"], "A, Б");
        assert_eq!(items[0]["password"], "it's:#");
        assert_eq!(items[0]["ws-opts.headers.Host"], "a,b:c");
        assert_eq!(items[1]["password"], "p'q#1");
        assert_eq!(items[1]["reality-opts.short-id"], "0001");
    }
}
