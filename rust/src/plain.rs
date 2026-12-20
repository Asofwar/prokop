use super::{domain, ip, Error};
use serde_json::{json, Value};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufRead, BufReader};

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Domains,
    Subnets,
}

impl Kind {
    pub(super) fn parse(value: &OsStr) -> Result<Self, Error> {
        match value.to_str() {
            Some("domains") => Ok(Self::Domains),
            Some("subnets") => Ok(Self::Subnets),
            _ => Err(Error::Usage),
        }
    }
}

struct Input {
    values: Vec<Value>,
    invalid: Vec<String>,
}

fn read(mut input: impl BufRead, kind: Kind, report: bool) -> Result<Input, Error> {
    let mut values = Vec::new();
    let mut invalid = Vec::new();
    let mut line = String::new();
    while input.read_line(&mut line)? != 0 {
        if line.contains('\0') {
            return Err(Error::Unsupported);
        }
        let s = line.trim_matches([' ', '\t', '\n', '\r']);
        if !s.is_empty() {
            let normalized = match kind {
                Kind::Domains => {
                    domain::suffix(s.trim_matches(|c: char| c.is_ascii_whitespace() || c == '\x0b'))
                }
                Kind::Subnets => ip::nft(s).then(|| s.to_owned()),
            };
            if let Some(value) = normalized {
                values.push(Value::String(value));
            } else if report {
                invalid.push(s.to_owned());
            }
        }
        line.clear();
    }
    Ok(Input { values, invalid })
}

// The 2.x comparator compares the JSON representation, including quotes.
// In canonical domains and prefixes every byte sorts after the closing
// quote, so ordinary byte ordering also gives the same prefix order.
fn unique(values: &mut Vec<Value>) {
    if values.iter().all(|v| {
        v.as_str()
            .is_some_and(|s| s.bytes().all(|b| b > b'"' && b != b'\\'))
    }) {
        values.sort_unstable_by(|a, b| a.as_str().cmp(&b.as_str()));
        values.dedup();
    } else {
        values.sort_by_cached_key(super::json_text);
        values.dedup_by(|a, b| super::json_text(a) == super::json_text(b));
    }
}

pub(super) fn patch(mut source: Value, key: &str, mut values: Vec<Value>, chunk: usize) -> Value {
    if !source.is_object() {
        source = json!({});
    }
    if !source["rules"].is_array() {
        source["rules"] = json!([]);
    }
    let rules = source["rules"].as_array_mut().unwrap();
    if let Some(rule) = rules
        .iter_mut()
        .find(|rule| rule.is_object() && !rule[key].is_null())
    {
        if let Value::Array(mut old) = rule[key].take() {
            values.append(&mut old);
        }
        unique(&mut values);
        rule[key] = Value::Array(values);
    } else {
        // A first block is appended as is; the next one sorts the union.
        if values.len() > chunk {
            unique(&mut values);
        }
        let mut rule = json!({});
        rule[key] = Value::Array(values);
        rules.push(rule);
    }
    source
}

// In-process variant for mixed local sources. An empty pass (e.g. no
// addresses in a domains-only list) must retain all earlier matchers.
#[cfg(unix)]
pub(super) fn extend(source: Value, kind: Kind, key: &str, file: &OsStr) -> Result<Value, Error> {
    let input = read(BufReader::new(File::open(file)?), kind, false)?;
    Ok(if input.values.is_empty() {
        source
    } else {
        patch(source, key, input.values, 5000)
    })
}

pub(super) fn import(
    kind: Kind,
    key: &str,
    chunk: usize,
    report: bool,
    file: &OsStr,
    source: Value,
) -> Result<Value, Error> {
    let input = read(BufReader::new(File::open(file)?), kind, report)?;
    let accepted = input.values.len();
    let counts: Vec<usize> = if report {
        input.values.chunks(chunk).map(<[Value]>::len).collect()
    } else {
        Vec::new()
    };
    let mut result = json!({"version":1,"kind":"import","key":key,"accepted":accepted,
        "counts":counts,"source":null});
    result["invalid"] = input.invalid.into();
    if accepted > 0 {
        result["source"] = patch(source, key, input.values, chunk);
    }
    Ok(result)
}

// Keep the standalone plain-v1 protocol for existing callers.
pub(super) fn values(kind: Kind, chunk: usize, file: &OsStr) -> Result<Value, Error> {
    let mut values = read(BufReader::new(File::open(file)?), kind, false)?.values;
    if values.len() > chunk {
        unique(&mut values);
    }
    let kind = match kind {
        Kind::Domains => "domains",
        Kind::Subnets => "subnets",
    };
    let mut result = json!({"version":1,"kind":kind,"count":values.len()});
    result["values"] = Value::Array(values);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary_counts_valid_entries_before_deduplication() {
        let input = b".Z.test\r\n*.bad\nz.test\n.Z.TEST\n";
        let parsed = read(&input[..], Kind::Domains, true).unwrap();
        assert_eq!(parsed.invalid, ["*.bad"]);
        let source = patch(json!({}), "domain_suffix", parsed.values.clone(), 3);
        assert_eq!(
            source["rules"][0]["domain_suffix"],
            json!([".z.test", "z.test", ".z.test"])
        );
        let source = patch(json!({}), "domain_suffix", parsed.values, 2);
        assert_eq!(
            source["rules"][0]["domain_suffix"],
            json!([".z.test", "z.test"])
        );
    }

    #[test]
    fn generic_patch_deduplicates_by_encoded_text() {
        let mut values = vec![
            json!({"a":1,"b":2}),
            json!({"b":2,"a":1}),
            json!({"a":1,"b":2}),
        ];
        unique(&mut values);
        assert_eq!(values.len(), 2);
    }

    #[test]
    fn preserves_other_fields_and_later_rules() {
        let source =
            json!({"version":3,"rules":[{"port":80,"ip_cidr":["::2"]},{"ip_cidr":["::3"]}]});
        let patched = patch(source, "ip_cidr", vec!["::1".into(), "::2".into()], 20);
        assert_eq!(
            patched,
            json!({"version":3,"rules":[{"port":80,"ip_cidr":["::1","::2"]},{"ip_cidr":["::3"]}]})
        );
    }

    #[test]
    fn preserve_address_spelling() {
        let input =
            b"10.0.0.1.\n10.0.0.1/32\n10.0.0.1/33\n001.0.0.1\n2001:DB8::F/128\n::/129\n::/0\n";
        assert_eq!(
            read(&input[..], Kind::Subnets, false).unwrap().values,
            ["10.0.0.1.", "10.0.0.1/32", "2001:DB8::F/128", "::/0"]
        );
    }
}
