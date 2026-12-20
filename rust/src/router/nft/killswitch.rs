//! Render without issuing mutations. Read the live table once, falling
//! back to an individual query for sets omitted from that snapshot.
use super::*;
use std::collections::HashMap;
use std::fmt::Write as _;

fn compact(s: &str) -> String {
    s.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

fn table_sets(live: &str) -> HashMap<String, String> {
    let dump = output("nft", &["list", "table", "inet", live]);
    let mut found = HashMap::new();
    let mut lines = dump.lines();
    let mut current = None;
    while let Some(raw) = lines.next() {
        let line = raw.trim();
        if let Some(name) = line.strip_prefix("set ").and_then(|s| s.strip_suffix(" {")) {
            if name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                current = Some(name);
                found.insert(name.into(), String::new());
            }
            continue;
        }
        let Some(name) = current else {
            continue;
        };
        if let Some(first) = line.strip_prefix("elements = {") {
            let mut text = String::new();
            for part in std::iter::once(first).chain(lines.by_ref()) {
                if let Some((items, _)) = part.split_once('}') {
                    text.push_str(items);
                    found.insert(name.into(), compact(&text));
                    break;
                }
                text.push_str(part);
                text.push(' ');
            }
        }
    }
    found
}

fn elements(live: &str, name: &str) -> Result<String> {
    let out = output("nft", &["list", "set", "inet", live, name]);
    if out.is_empty() {
        return Err(Failure(
            1,
            format!("live set {name} is missing from table {live}"),
        ));
    }
    Ok(out
        .split_once("elements = {")
        .and_then(|(_, tail)| tail.split_once('}'))
        .map_or_else(String::new, |(s, _)| compact(s)))
}

fn header(snapshot: &Value, p: &Priority<'_>, interfaces: &[String], nft: &mut Nft) -> Result<()> {
    nft.create()?;
    nft.emit("delete", "table", &[])?;
    nft.create()?;
    nft.interval(p.interfaces, "ifname")?;
    nft.elements(p.interfaces, &interfaces.join(", "))?;
    for (name, kind, entries) in [
        ("localv4", "ipv4_addr", base::LOCAL4),
        ("localv6", "ipv6_addr", base::LOCAL6),
    ] {
        nft.interval(name, kind)?;
        nft.elements(name, &entries.replace(',', ", "))?;
    }
    nft.emit("add", "counter", &["ks_fakeip"])?;
    for s in snapshot.items("sections").iter().filter(|s| keep(s)) {
        nft.emit("add", "counter", &[&format!("ks_{}", s.s(".name"))])?;
    }
    nft.emit("add", "chain", &["ks_reject"])?;
    nft.rule("ks_reject", "meta l4proto tcp reject with tcp reset")?;
    nft.rule("ks_reject", "reject with icmpx admin-prohibited")?;
    nft.emit("add", "chain", &["priority_rules"])?;
    nft.chain(
        "ks_dns",
        "{ type nat hook prerouting priority -102; policy accept; }",
    )?;
    nft.chain(
        "ks_forward",
        "{ type filter hook forward priority -5; policy accept; }",
    )?;
    nft.rule("ks_forward", "meta l4proto != { tcp, udp } return")?;
    if snapshot["settings"].on("exclude_ntp") {
        nft.rule("ks_forward", "udp dport 123 return")?;
    }
    nft.rule("ks_forward", "ct direction reply return")?;
    nft.rule("ks_forward", "ct status dnat return")?;
    nft.rule("ks_forward", "iifname != @ks_interfaces return")?;
    for (ip, range) in ["ip", "ip6"].into_iter().zip(p.fake) {
        nft.rule(
            "ks_forward",
            &format!("{ip} daddr {range} counter name ks_fakeip jump ks_reject"),
        )?;
    }
    nft.rule("ks_forward", "ip daddr @localv4 return")?;
    nft.rule("ks_forward", "ip6 daddr @localv6 return")?;
    nft.rule("ks_forward", "jump priority_rules")?;
    let plan = intercept::Plan::new(snapshot);
    let enabled = plan.is_some();
    let plan = plan.unwrap_or_default();
    plan.sets(nft)?;
    if enabled {
        nft.chain(
            "ks_dns_intercept",
            "{ type nat hook prerouting priority -100; policy accept; }",
        )?;
        plan.rules(nft, "ks_dns_intercept", p.interfaces, p.local)?;
    }
    nft.native_guard(snapshot)
        .map_err(|_| Failure(1, "could not render Native kill-switch".into()))
}

fn render(snapshot: &Value, args: &[&str], result: &mut Value) -> Result<()> {
    let (live, table, out) = (arg(args, 0), arg(args, 1), arg(args, 2));
    if !guard::valid_name(table) {
        return Err(invalid("invalid kill-switch table name"));
    }
    let mut last = None;
    let sections = snapshot.items("sections");
    for (i, s) in sections.iter().enumerate() {
        if keep(s) {
            array(&mut result["sections"]).push(s[".name"].clone());
            last = Some(i);
        }
    }
    let last = last.ok_or_else(|| invalid("no protected sections"))?;
    let settings = &snapshot["settings"];
    let names =
        priority::interfaces(settings).map_err(|_| invalid("invalid source network interface"))?;
    if names.is_empty() {
        return Err(invalid("no source network interfaces"));
    }
    let voice = settings.s("__voice_ports");
    let p = Priority {
        interfaces: "ks_interfaces",
        local: ["localv4", "localv6"],
        mark: "0",
        fake: [
            field_or(args, 3, priority::V4),
            field_or(args, 4, priority::V6),
        ],
        voice: &voice,
    };
    let mut nft = Nft::new(table);
    nft.rendered = Some("# Prokop VPN kill-switch. Generated; do not edit.\n".to_owned());
    header(snapshot, &p, &names, &mut nft)?;
    let mut data = nft.rendered.take().ok_or_else(failed)?;
    let mut tails = String::new();
    let mut count = 0;
    let mut seen = None;
    let output = format!("add rule inet {table} priority_output_rules ");
    let set = format!("add set inet {table} ");
    for s in &sections[..=last] {
        let r = Rule::new(s);
        if !s.flag("enabled", true) || !r.needs_sets() {
            continue;
        }
        let protected = keep(s);
        nft.rendered = Some(String::new());
        nft.verdict = Some(if protected {
            format!("counter name ks_{} jump ks_reject", r.named())
        } else {
            "return".into()
        });
        nft.priority(&r, &p)
            .map_err(|_| invalid(format!("could not build rules for section {}", r.named())))?;
        if protected {
            array(&mut result["rule_sections"]).push(r.named().into());
        }
        let source = seen.get_or_insert_with(|| table_sets(live));
        for line in nft.rendered.take().ok_or_else(failed)?.lines() {
            if line.starts_with(&output) {
                continue;
            }
            let _ = writeln!(data, "{line}");
            let Some(name) = line
                .strip_prefix(&set)
                .and_then(|s| s.split_ascii_whitespace().next())
            else {
                continue;
            };
            let values = match source.get(name) {
                Some(v) => v.clone(),
                None => elements(live, name)?,
            };
            if !values.is_empty() {
                let _ = writeln!(tails, "add element inet {table} {name} {{ {values} }}");
                count += 1;
                result["set_elements"] = count.into();
            }
        }
    }
    data += &tails;
    checked_file(out, data).map_err(|_| invalid(format!("could not write {out}")))?;
    Ok(())
}

pub(in crate::router) fn protection(snapshot: &Value, args: &[&str]) -> Value {
    let mut result =
        json!({"ok":false,"sections":[],"rule_sections":[],"set_elements":0,"error":""});
    let status = render(snapshot, args, &mut result);
    match status {
        Ok(()) => result["ok"] = true.into(),
        Err(e) => result["error"] = e.1.into(),
    }
    result
}
