//! Conservative check of all paths a test connection can traverse.
//! Unknown selectors and unresolvable chain calls are explicit failures.
use super::*;
use std::net::Ipv4Addr;
mod chains;
mod policy;
mod reply;
pub(super) use reply::sets as reply_sets;

type Span = (u64, u64);
fn ports(o: &Value) -> Span {
    (
        o["sport_range"][0].as_u64().unwrap_or(61000),
        o["sport_range"][1].as_u64().unwrap_or(61063),
    )
}
fn service(o: &Value) -> u64 {
    o["dport"].as_u64().unwrap_or(443)
}
fn in_prefix(ip: &str, addr: &str, bits: u64) -> Option<bool> {
    if bits > 32 {
        return None;
    }
    let a = u32::from(ip.parse::<Ipv4Addr>().ok()?);
    let b = u32::from(addr.parse::<Ipv4Addr>().ok()?);
    Some(u64::from(a ^ b) >> (32 - bits) == 0)
}
fn mark_match(m: &Value, mark: u32) -> Option<bool> {
    let mut left = &m["left"];
    let mut v = mark;
    if let Some(terms) = left["&"].as_array().filter(|v| v.len() == 2) {
        v &= num(&text(&terms[1]))?;
        left = &terms[0];
    }
    if left["meta"]["key"] != "mark" {
        return None;
    }
    let right = &m["right"];
    let set = right["set"]
        .as_array()
        .map_or_else(|| std::slice::from_ref(right), Vec::as_slice);
    let mut hit = false;
    for item in set {
        hit |= v == num(&text(item))?;
    }
    match m.opt("op", "==").as_str() {
        "==" | "in" => Some(hit),
        "!=" => Some(!hit),
        _ => None,
    }
}
#[derive(Default)]
struct Report {
    violations: Vec<Value>,
    bypass: Vec<Value>,
    foreign: Vec<Value>,
    caveats: Vec<String>,
}
impl Report {
    fn violation(&mut self, code: &str, detail: &str) {
        self.violations
            .push(json!({"code":code,"detail":(!detail.is_empty()).then_some(detail)}));
    }
    fn finish(self, mark: u32) -> Value {
        let ok = self.violations.is_empty();
        json!({"ok":ok,"reason":(!ok).then_some("isolation_unavailable"),"probe_mark":format!("0x{mark:08x}"),
             "violations":self.violations,"bypass":self.bypass,"foreign_chains":self.foreign,"caveats":self.caveats})
    }
}
pub(super) fn evaluate(listing: &[Value], routes: &Value, o: &Value, c: &Value) -> Value {
    let mut report = Report::default();
    let mark = num(&o.opt("probe_mark", &c.s("NFT_OUTBOUND_MARK"))).unwrap_or(0);
    let number = |k: &str| num(&c.s(k)).unwrap_or(0);
    let other = [
        "NFT_FAKEIP_MARK",
        "ZAPRET_DESYNC_MARK",
        "ZAPRET_DESYNC_MARK_POSTNAT",
        "ZAPRET2_DESYNC_MARK",
        "ZAPRET2_DESYNC_MARK_POSTNAT",
    ]
    .iter()
    .fold(0, |total, k| total | number(k));
    if mark == 0 || mark & other != 0 {
        report.violation("probe_mark_overlap", &format!("0x{mark:08x}"));
    }
    for provider in ["ZAPRET", "ZAPRET2"] {
        let base = number(&format!("{provider}_ROUTE_MARK_BASE"));
        let size = number(&format!("{provider}_QUEUE_RANGE_SIZE"));
        if mark > base && mark - base <= size {
            report.violation(
                "probe_mark_overlap",
                &format!("route mark range 0x{base:08x}"),
            );
        }
    }
    if !o["legacy_tables"].is_null() {
        if !o["legacy_tables"].is_array() {
            report.violation("legacy_iptables_unknown", "");
        } else if !o.items("legacy_tables").is_empty() {
            report.violation(
                "legacy_iptables_present",
                &o.list("legacy_tables").join(","),
            );
        }
    }
    chains::check(&mut report, listing, o, c, mark);
    policy::evaluate(&mut report, routes, o, mark, number("ZAPRET_DESYNC_MARK"));
    report.finish(mark)
}
pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    if arg(args, 0) != "evaluate" {
        return Err(invalid(
            "Usage: autotune/contract.uc evaluate <nft-json> [context-json]",
        ));
    }
    let listing = read_json(arg(args, 1));
    let context = match arg(args, 2) {
        "" => Value::Null,
        path => match read_json(path) {
            v if v.is_object() => v,
            _ => json!({"ip_rules":"unavailable"}),
        },
    };
    let constants = router.data("constants", json!({}))?;
    let response = evaluate(
        listing.items("nftables"),
        &context["ip_rules"],
        &context["options"],
        &constants,
    );
    println!("{}", json_text(&response));
    Ok(u8::from(!response.on("ok")))
}
