use super::*;
use std::collections::{HashMap, HashSet};
type Key<'a> = (&'a str, &'a str, &'a str);
struct Chain<'a> {
    chain: &'a Value,
    rules: Vec<&'a Value>,
}
struct Table<'a> {
    chains: HashMap<Key<'a>, Chain<'a>>,
    order: Vec<Key<'a>>,
    prod: String,
    own: String,
    priority: i64,
    mark: u32,
    options: &'a Value,
}
fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
fn expr(e: &Value) -> &str {
    e.as_object()
        .filter(|o| o.len() == 1)
        .and_then(|o| o.keys().next())
        .map_or("", String::as_str)
}
fn bypass(rule: &Value, mark: u32) -> bool {
    let (mut matched, mut verdict) = (false, false);
    for e in rule.items("expr") {
        match expr(e) {
            "counter" => {}
            "match" if mark_match(&e["match"], mark) == Some(true) => matched = true,
            "accept" | "return" if !verdict => verdict = true,
            _ => return false,
        }
    }
    matched && verdict
}
fn prefix_risk(rule: &Value) -> Option<&str> {
    let mut verdicts = 0;
    for e in rule.items("expr") {
        match expr(e) {
            "match" | "counter" => {}
            "accept" | "return" => verdicts += 1,
            "" => return Some("invalid"),
            key => return Some(key),
        }
    }
    (verdicts > 1).then_some("multiple_verdicts")
}
fn safe_mangle(m: &Value, mark: Option<u32>, rule: &Value) -> bool {
    let target = &m["key"];
    if target["meta"].is_object() {
        return match field(&target["meta"], "key") {
            "priority" | "nftrace" => true,
            "mark" => {
                mark.is_some()
                    && num(&m.s("value")) == mark
                    && rule.items("expr").iter().any(|e| {
                        let cm = &e["match"];
                        cm["left"]["socket"]["key"] == "cgroupv2" && cm.opt("op", "==") == "=="
                    })
            }
            _ => false,
        };
    }
    target["tcp option"]["name"] == "maxseg"
        || matches!(field(&target["payload"], "protocol"), "ip" | "ip6")
            && target["payload"]["field"] == "dscp"
}
fn vmap(e: &Value) -> Option<Vec<&str>> {
    let mut targets = vec![];
    for entry in e["vmap"]["data"]["set"].as_array()? {
        let v = &entry[1];
        match expr(v) {
            key @ ("jump" | "goto") => targets.push(field(&v[key], "target")),
            "accept" | "drop" | "return" | "continue" => {}
            _ => return None,
        }
    }
    Some(targets)
}
impl<'a> Table<'a> {
    fn new(listing: &'a [Value], options: &'a Value, c: &Value, mark: u32) -> Self {
        let mut chains = HashMap::new();
        let mut order = Vec::new();
        for item in listing {
            let v = &item["chain"];
            if !v.is_object() {
                continue;
            }
            let key = (field(v, "family"), field(v, "table"), field(v, "name"));
            if chains
                .insert(
                    key,
                    Chain {
                        chain: v,
                        rules: vec![],
                    },
                )
                .is_none()
            {
                order.push(key)
            }
        }
        for item in listing {
            let r = &item["rule"];
            if !r.is_object() {
                continue;
            }
            let key = (field(r, "family"), field(r, "table"), field(r, "chain"));
            if let Some(chain) = chains.get_mut(&key) {
                chain.rules.push(r);
            }
        }
        Self {
            chains,
            order,
            prod: options.opt("prod_table", &c.s("NFT_TABLE_NAME")),
            own: options.opt("own_table", "ProkopAutotuneProbe"),
            priority: options["own_priority"].as_i64().unwrap_or(-151),
            mark,
            options,
        }
    }
    fn production(&self, report: &mut Report) {
        let (mut seen, mut output) = (false, false);
        for &key in &self.order {
            if key.0 != "inet" || key.1 != self.prod {
                continue;
            }
            seen = true;
            let entry = &self.chains[&key];
            let chain = entry.chain;
            let hook = field(chain, "hook");
            if !matches!(hook, "output" | "postrouting" | "egress") {
                continue;
            }
            output = true;
            let name = format!("{}/{}", key.1, key.2);
            let Some(prio) = chain["prio"].as_i64() else {
                report.violation("production_chain_priority_unknown", &name);
                continue;
            };
            if hook == "output" && prio <= self.priority {
                report.violation(
                    "production_chain_not_after_probe",
                    &format!("{name} priority {prio}"),
                );
            }
            if chain["policy"] != "accept" {
                report.violation(
                    "production_chain_policy",
                    &format!("{name} policy {}", chain.s("policy")),
                );
            }
            let Some(pos) = entry.rules.iter().position(|r| bypass(r, self.mark)) else {
                report.violation("bypass_rule_missing", &name);
                continue;
            };
            if let Some((index, risk)) = entry.rules[..pos]
                .iter()
                .enumerate()
                .find_map(|(i, r)| Some((i, prefix_risk(r)?)))
            {
                report.violation(
                    "unsafe_rule_before_bypass",
                    &format!("{name} rule #{}: {risk}", index + 1),
                );
            } else {
                report.bypass.push(json!({"chain":name,"hook":hook,"priority":prio,"position":pos+1,"handle":entry.rules[pos]["handle"]}));
            }
        }
        if !seen {
            report.violation("production_table_absent", &self.prod)
        } else if !output {
            report.violation("production_output_chain_absent", &self.prod)
        }
    }
    fn inspect(&self, report: &mut Report, inbound: bool) {
        for &key in &self.order {
            let prod = key.0 == "inet" && key.1 == self.prod;
            if key.0 == "inet" && key.1 == self.own || prod && !inbound {
                continue;
            }
            let chain = self.chains[&key].chain;
            let hook = field(chain, "hook");
            let name = format!("{} {}/{}", key.0, key.1, key.2);
            if inbound {
                if !matches!(hook, "prerouting" | "ingress" | "input") {
                    continue;
                }
            } else {
                if !matches!(hook, "output" | "postrouting" | "egress") {
                    continue;
                }
                report.foreign.push(json!({"chain":name,"hook":hook,"priority":chain["prio"],
                    "before_probe":hook=="output" && chain["prio"].as_i64().is_some_and(|p|p<=self.priority)}));
            }
            if chain["policy"] == "drop" {
                let direction = if inbound { "reply" } else { "output" };
                report
                    .caveats
                    .push(format!("{name}: policy drop on the {direction} path"));
            }
            let code = if !inbound {
                "foreign_chain_unsafe"
            } else if prod {
                "reply_path_unsafe"
            } else {
                "foreign_reply_unsafe"
            };
            let mut stack = vec![key];
            let mut seen = HashSet::new();
            while let Some(k) = stack.pop() {
                if !seen.insert(k) {
                    continue;
                }
                let via = format!("{}|{}|{}", k.0, k.1, k.2);
                let Some(entry) = self.chains.get(&k) else {
                    report.violation(
                        if prod {
                            "production_chain_unresolved"
                        } else {
                            "foreign_chain_unresolved"
                        },
                        &via,
                    );
                    continue;
                };
                for (i, r) in entry.rules.iter().enumerate() {
                    for e in r.items("expr") {
                        let statement = expr(e);
                        let risk = match statement {
                            "match" if inbound && reply::fails(&e["match"], self.options) => break,
                            "match" | "counter" | "accept" | "return" | "continue" | "limit"
                            | "log" | "quota" | "masquerade" | "snat" | "notrack" => continue,
                            "drop" | "reject" => {
                                if !inbound {
                                    report.caveats.push(format!(
                                        "{name} via {via} rule #{}: {statement} on the output path",
                                        i + 1
                                    ));
                                }
                                continue;
                            }
                            "jump" | "goto" => {
                                stack.push((key.0, key.1, field(&e[statement], "target")));
                                continue;
                            }
                            "vmap" => match vmap(e) {
                                Some(targets) => {
                                    stack.extend(targets.into_iter().map(|t| (key.0, key.1, t)));
                                    continue;
                                }
                                None => "opaque verdict map".into(),
                            },
                            "mangle"
                                if safe_mangle(
                                    &e["mangle"],
                                    (!inbound).then_some(self.mark),
                                    r,
                                ) =>
                            {
                                continue
                            }
                            "mangle" => format!("mangle {}", json_text(&e["mangle"]["key"])),
                            "" => "invalid_statement".into(),
                            _ => statement.to_owned(),
                        };
                        report
                            .violation(code, &format!("{name} via {via} rule #{}: {risk}", i + 1));
                    }
                }
            }
        }
    }
}
pub(super) fn check(report: &mut Report, listing: &[Value], o: &Value, c: &Value, mark: u32) {
    let table = Table::new(listing, o, c, mark);
    table.production(report);
    table.inspect(report, true);
    table.inspect(report, false);
}
