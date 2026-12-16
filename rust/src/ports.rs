use super::Error;
use serde_json::Value;

type Interval = (u16, u16);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Ports {
    Any,
    Only(Vec<Interval>), // An empty intersection matches nothing.
}

pub(super) fn items(value: &Value) -> &[Value] {
    match value {
        Value::Null => &[],
        Value::Array(values) => values,
        single => std::slice::from_ref(single),
    }
}

fn number(text: &str) -> Option<u16> {
    let digits = text.trim_matches([' ', '\t', '\n', '\r']);
    if !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u16>().ok().filter(|n| *n > 0)
}

fn interval(text: &str, open: bool) -> Option<Interval> {
    let text = text.trim_matches([' ', '\t', '\n', '\r']);
    match text.split_once(':').or_else(|| text.split_once('-')) {
        Some((lo, hi)) => {
            let start = if open && lo.is_empty() {
                1
            } else {
                number(lo)?
            };
            let end = if open && hi.is_empty() {
                u16::MAX
            } else {
                number(hi)?
            };
            (start <= end).then_some((start, end))
        }
        None => number(text).map(|n| (n, n)),
    }
}

fn merged(mut ranges: Vec<Interval>) -> Ports {
    ranges.sort_unstable();
    let mut out: Vec<Interval> = Vec::with_capacity(ranges.len());
    for (lo, hi) in ranges {
        if let Some(last) = out.last_mut() {
            if lo <= last.1.saturating_add(1) {
                last.1 = last.1.max(hi);
                continue;
            }
        }
        out.push((lo, hi));
    }
    Ports::Only(out)
}

impl Ports {
    pub(super) fn parse(ports: &Value, ranges: &Value, bypass: bool) -> Result<Self, Error> {
        let mut values = Vec::new();
        for (field, open) in [(ports, false), (ranges, true)] {
            for value in items(field) {
                let pair = match value {
                    // Leave integer overflow and unexpected field shapes to ucode.
                    Value::String(s) if s.len() <= 18 && !s.contains('\0') => interval(s, open),
                    Value::Number(n) if n.is_i64() => interval(&n.to_string(), open),
                    Value::Null | Value::Bool(_) => None,
                    _ => return Err(Error::Unsupported),
                };
                if let Some(pair) = pair {
                    values.push(pair);
                }
            }
        }
        if values.is_empty() && !(bypass && (!ports.is_null() || !ranges.is_null())) {
            return Ok(Self::Any);
        }
        Ok(merged(values))
    }

    pub(super) fn direct(rule: &Value, bypass: bool) -> Result<Self, Error> {
        Self::parse(&rule["port"], &rule["port_range"], bypass)
    }

    pub(super) fn empty(&self) -> bool {
        matches!(self, Self::Only(v) if v.is_empty())
    }

    pub(super) fn intersect(&self, other: &Self) -> Self {
        let (Self::Only(a), Self::Only(b)) = (self, other) else {
            return if *self == Self::Any {
                other.clone()
            } else {
                self.clone()
            };
        };
        let mut pairs = Vec::new();
        let (mut i, mut j) = (0, 0);
        while i < a.len() && j < b.len() {
            let lo = a[i].0.max(b[j].0);
            let hi = a[i].1.min(b[j].1);
            if lo <= hi {
                pairs.push((lo, hi));
            }
            if a[i].1 < b[j].1 {
                i += 1;
            } else {
                j += 1;
            }
        }
        Self::Only(pairs)
    }

    // Capture needs the ports allowed by every child of an AND, including
    // nested groups. A single unscoped child makes an OR unscoped.
    pub(super) fn required(rule: &Value) -> Result<Self, Error> {
        let mut own = Self::direct(rule, false)?;
        if rule["type"] != "logical" {
            return Ok(own);
        }
        let Some(children) = rule["rules"].as_array() else {
            return Ok(own);
        };
        if rule["mode"] == "or" && !children.is_empty() {
            let mut union = Vec::new();
            for child in children {
                match Self::required(child)? {
                    Self::Any => return Ok(own),
                    Self::Only(ranges) => union.extend(ranges),
                }
            }
            return Ok(own.intersect(&merged(union)));
        }
        for child in children {
            own = own.intersect(&Self::required(child)?);
            if own.empty() {
                break;
            }
        }
        Ok(own)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn intersection_and_adjacency_at_the_limit() {
        let x = merged(vec![(65535, 65535), (9, 10), (1, 8), (65534, 65535)]);
        assert_eq!(x, Ports::Only(vec![(1, 10), (65534, 65535)]));
        let y = merged(vec![(3, 6), (8, 11), (100, 65534)]);
        assert_eq!(
            x.intersect(&y),
            Ports::Only(vec![(3, 6), (8, 10), (65534, 65534)])
        );
        assert_eq!(x.intersect(&y), y.intersect(&x));
        assert!(x.intersect(&merged(vec![(11, 15)])).empty());
    }

    #[test]
    fn invalid_filter_does_not_grant_bypass() {
        let rule = json!({"port":["",0,"99-98","443:",65536]});
        assert!(Ports::direct(&rule, true).unwrap().empty());
        assert_eq!(Ports::direct(&rule, false).unwrap(), Ports::Any);
        assert_eq!(
            Ports::direct(&json!({"port_range":[":9","10-11","65535:"]}), true).unwrap(),
            Ports::Only(vec![(1, 11), (65535, 65535)])
        );
    }
}
