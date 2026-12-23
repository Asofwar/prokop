//! A policy lookup can see either all, some or none of the probe's
//! addresses/ports/marks. An unknown selector never proves isolation.
use super::*;
const KEYS: &[&str] = &[
    "priority",
    "src",
    "srclen",
    "dst",
    "dstlen",
    "table",
    "fwmark",
    "fwmask",
    "not",
    "iif",
    "oif",
    "ipproto",
    "sport",
    "dport",
    "sport_start",
    "sport_end",
    "dport_start",
    "dport_end",
    "uidrange",
    "uid_start",
    "uid_end",
    "suppress_prefixlen",
    "suppress_ifgroup",
    "protocol",
    "action",
    "goto",
    "flags",
    "l3mdev",
    "nop",
    "tos",
    "dscp",
];

#[derive(PartialEq, Eq, Clone, Copy)]
enum Coverage {
    None,
    Some,
    All,
    Unknown,
}
impl Coverage {
    fn yes(v: bool) -> Self {
        if v {
            Self::All
        } else {
            Self::None
        }
    }
    fn hits(total: usize, matched: usize) -> Self {
        if matched == total {
            Self::All
        } else if matched == 0 {
            Self::None
        } else {
            Self::Some
        }
    }
}
fn range(rule: &Value, k: &str) -> Option<Option<Span>> {
    let start = &rule[format!("{k}_start")];
    let end = &rule[format!("{k}_end")];
    if !start.is_null() {
        let first = decimal(&text(start))?;
        return Some(Some((
            first,
            if end.is_null() {
                first
            } else {
                decimal(&text(end))?
            },
        )));
    }
    let value = if k == "uid" {
        &rule["uidrange"]
    } else {
        &rule[k]
    };
    if value.is_null() {
        return Some(None);
    }
    let raw = text(value);
    let (a, b) = raw.split_once('-').unwrap_or((&raw, &raw));
    Some(Some((decimal(a)?, decimal(b)?)))
}
struct Packet<'a> {
    marks: &'a [u32],
    uids: Vec<u64>,
    sport: Span,
    dport: u64,
    options: &'a Value,
}
impl Packet<'_> {
    fn selects(&self, r: &Value) -> Option<bool> {
        if r.as_object()?.keys().any(|k| !KEYS.contains(&k.as_str())) {
            return None;
        }
        if r.get("nop").is_some() || r.get("l3mdev").is_some() {
            return Some(false);
        }
        let mut states = Vec::with_capacity(10);
        if !r["fwmark"].is_null() {
            let value = num(&r.s("fwmark"))?;
            let mask = if r["fwmask"].is_null() {
                u32::MAX
            } else {
                num(&r.s("fwmask"))?
            };
            let hits = self
                .marks
                .iter()
                .filter(|&&m| (m ^ value) & mask == 0)
                .count();
            states.push(Coverage::hits(self.marks.len(), hits));
        }
        if !r["iif"].is_null() {
            states.push(Coverage::yes(r["iif"] == "lo"));
        }
        if !r["oif"].is_null() {
            states.push(Coverage::None);
        }
        if !r["ipproto"].is_null() {
            states.push(Coverage::yes(matches!(
                r.s("ipproto").as_str(),
                "tcp" | "6"
            )));
        }
        for key in ["tos", "dscp"] {
            if !r[key].is_null() {
                states.push(Coverage::yes(num(&r.s(key))? == 0));
            }
        }
        if let Some((lo, hi)) = range(r, "sport")? {
            states.push(if self.sport.1 < lo || self.sport.0 > hi {
                Coverage::None
            } else if self.sport.0 >= lo && self.sport.1 <= hi {
                Coverage::All
            } else {
                Coverage::Some
            });
        }
        if let Some((lo, hi)) = range(r, "dport")? {
            states.push(Coverage::yes((lo..=hi).contains(&self.dport)));
        }
        if let Some((lo, hi)) = range(r, "uid")? {
            let hits = self
                .uids
                .iter()
                .filter(|&&v| (lo..=hi).contains(&v))
                .count();
            states.push(Coverage::hits(self.uids.len(), hits));
        }
        for (key, addr) in [("dst", "target"), ("src", "probe_saddr")] {
            if r[key].is_null() || r[key] == "all" {
                continue;
            }
            let prefix = decimal(&r.opt(&format!("{key}len"), "32"))?;
            states.push(
                in_prefix(&self.options.s(addr), &r.s(key), prefix)
                    .map_or(Coverage::Unknown, Coverage::yes),
            );
        }
        let negate = r.get("not").is_some();
        if states.contains(&Coverage::None) {
            Some(negate)
        } else if states.contains(&Coverage::Unknown) {
            None
        } else {
            Some(!negate || states.contains(&Coverage::Some))
        }
    }
}
pub(super) fn evaluate(
    report: &mut Report,
    rules: &Value,
    options: &Value,
    mark: u32,
    desync: u32,
) {
    if rules.is_null() {
        return;
    }
    let Some(items) = rules.as_array() else {
        report.violation("ip_rules_unavailable", "");
        return;
    };
    let packet = Packet {
        marks: &[mark],
        uids: if options["uids"].is_array() {
            options
                .items("uids")
                .iter()
                .filter_map(|v| decimal(&text(v)))
                .collect()
        } else {
            vec![0]
        },
        sport: ports(options),
        dport: service(options),
        options,
    };
    let first = Packet {
        marks: &[0, desync, desync | mark],
        uids: packet.uids.clone(),
        ..packet
    };
    for rule in items {
        if !rule.is_object() {
            report.violation("ip_rule_unparsable", "");
            continue;
        }
        let table = rule.s("table");
        let action = rule.s("action");
        let to = if table.is_empty() {
            rule.opt("action", &rule.s("goto"))
        } else {
            table.clone()
        };
        let from = format!("priority {} -> {to}", rule.s("priority"));
        if !rule["action"].is_null()
            || !rule["goto"].is_null()
            || !matches!(
                table.as_str(),
                "local" | "main" | "default" | "255" | "254" | "253"
            )
        {
            match packet.selects(rule) {
                Some(false) => {}
                Some(true) => report.violation("policy_route_matches_probe_mark", &from),
                None => report.violation("policy_route_undecidable", &from),
            }
        }
        if matches!(action.as_str(), "blackhole" | "unreachable" | "prohibit")
            && first.selects(rule) != Some(false)
        {
            report.violation("policy_route_blocks_probe", &from);
        }
    }
}
