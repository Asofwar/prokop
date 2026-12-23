//! One representation for the dry-run model and the installed nft batch.
use super::*;
use std::fmt::Write as _;
#[derive(Clone)]
pub(super) struct Spec {
    pub comment: String,
    pub queue: Option<u64>,
    pub ports: [u64; 2],
    pub packets: Option<u64>,
}
impl Spec {
    pub fn new(id: &str, queue: Option<u64>, ports: [u64; 2], packets: Option<u64>) -> Self {
        let comment = if id.is_empty() {
            "probe".to_owned()
        } else if queue.is_some() {
            format!("probe:{id}")
        } else {
            format!("direct:{id}")
        };
        Self {
            comment,
            queue,
            ports,
            packets: if queue.is_some() { packets } else { None },
        }
    }
}
pub(super) fn slice(i: usize, n: usize, reserve: u64) -> [u64; 2] {
    let size = (LAST - FIRST + 1 - reserve) / n as u64;
    let low = FIRST + i as u64 * size;
    [low, low + size - 1]
}
pub(super) fn comment_id(comment: &str) -> Option<&str> {
    let (prefix, id) = comment.split_once(':')?;
    if !matches!(prefix, "probe" | "direct" | "released")
        || !(1..=40).contains(&id.len())
        || !id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
    {
        return None;
    }
    Some(id)
}
pub(super) fn kind(comment: &str) -> Option<&str> {
    if matches!(comment, "probe" | "direct" | "released") {
        return Some(comment);
    }
    comment_id(comment).and_then(|_| comment.split(':').next())
}
fn reply_map(spec: &[Spec]) -> Option<Vec<Value>> {
    if spec.len() < 2 {
        return None;
    }
    spec.iter().map(|rule|{
        let id=comment_id(&rule.comment)?;
        Some(json!({"name":format!("synack_{id}"),"key":format!("synack:{id}"),"sport":rule.ports}))
    }).collect()
}
impl Trial<'_> {
    fn chains(&self, ip: &str, spec: &[Spec], src: &str, individual: bool) -> Value {
        let probe = self.mark_value();
        let desync = self.desync_value();
        let tuple = json!({"daddr":ip,"dport":443,"sport":[FIRST,LAST]});
        let mut output = vec![
            json!({"comment":"reinjected","tuple":tuple,"mark":desync|probe,"set_mark":probe,"verdict":"return"}),
            json!({"comment":"reinjected_bare","tuple":tuple,"mark":desync,"set_mark":probe,"verdict":"return"}),
        ];
        for rule in spec {
            let mut t = tuple.clone();
            t["sport"] = json!(rule.ports);
            output.push(json!({"comment":rule.comment,"tuple":t,"mark":probe,"set_mark":null,"verdict":if rule.queue.is_some(){"queue"}else{"accept"},"queue":rule.queue,"packets":rule.packets}));
            if rule.packets.is_some() {
                let name = comment_id(&rule.comment)
                    .map_or_else(|| "unqueued".into(), |v| format!("unqueued:{v}"));
                output.push(json!({"comment":name,"tuple":t,"mark":probe,"set_mark":null,"verdict":"accept","queue":null,"packets":null}));
            }
        }
        output.push(json!({"comment":"unexpected","tuple":tuple,"mark":null,"set_mark":null,"verdict":"drop"}));
        let own = probe::ipv4(src).then_some(src);
        let mut replies = vec![];
        if let Some(map) = (!individual).then(|| reply_map(spec)).flatten() {
            replies.push(json!({"comment":"synack","reply":{"saddr":ip,"sport":443,"dport":[FIRST,LAST],"own":own},
                "syn_ack":true,"counter_map":map,"mark":null,"set_mark":null,"verdict":null}));
        } else {
            for rule in spec {
                let name = comment_id(&rule.comment)
                    .map_or_else(|| "synack".into(), |id| format!("synack:{id}"));
                replies.push(json!({"comment":name,"reply":{"saddr":ip,"sport":443,"dport":rule.ports,"own":own},
                    "syn_ack":true,"mark":null,"set_mark":null,"verdict":null}));
            }
        }
        if self.trace {
            replies.push(json!({"comment":"reply","reply":{"saddr":ip,"sport":443,"dport":[FIRST,LAST]},"mark":null,"set_mark":null,"verdict":null}));
        }
        json!([
            {"name":"premark","type":"route","hook":"output","priority":-152,"rules":[
                {"comment":"probe_mark","tuple":tuple,"mark":0,"set_mark":probe,"verdict":"accept"}
            ]},
            {"name":"output","type":"route","hook":"output","priority":-151,"rules":output},
            {"name":"replies","type":"filter","hook":"prerouting","priority":-175,"rules":replies}
        ])
    }
    pub(super) fn render(&self, rule: &Value) -> String {
        let reply = &rule["reply"];
        let mut out = if reply.is_object() {
            let d = &reply["dport"];
            format!(
                "ip saddr {} tcp sport 443 tcp dport {}-{}",
                reply.s("saddr"),
                d[0],
                d[1]
            )
        } else {
            let tuple = &rule["tuple"];
            let s = &tuple["sport"];
            format!(
                "ip daddr {} tcp dport 443 tcp sport {}-{}",
                tuple.s("daddr"),
                s[0],
                s[1]
            )
        };
        if rule.on("syn_ack") {
            out.push_str(" tcp flags & (syn | ack) == syn | ack ct direction reply");
            if let Some(own) = reply["own"].as_str() {
                let _ = write!(out, " ct original ip saddr {own}");
            }
        }
        if let Some(mark) = rule["mark"].as_u64() {
            let _ = write!(out, " meta mark 0x{mark:08x}");
        }
        if let Some(limit) = rule["packets"].as_u64() {
            out.push_str(" ct original packets 1");
            if limit != 1 {
                let _ = write!(out, "-{limit}");
            }
        }
        if self.trace {
            out.push_str(" meta nftrace set 1");
        }
        if let Some(mark) = rule["set_mark"].as_u64() {
            let _ = write!(out, " meta mark set 0x{mark:08x}");
        }
        out.push_str(" counter");
        if let Some(map) = rule["counter_map"].as_array() {
            let elements = map
                .iter()
                .map(|s| format!("{}-{} : \"{}\"", s["sport"][0], s["sport"][1], s.s("name")))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = write!(out, " name tcp dport map {{ {elements} }}");
        }
        match rule["verdict"].as_str() {
            Some("queue") => {
                let _ = write!(out, " queue num {}", rule["queue"]);
            }
            Some(v) => {
                let _ = write!(out, " {v}");
            }
            None => {}
        }
        let _ = write!(out, " comment \"{}\"", rule.s("comment"));
        out
    }
    fn batch(&self, chains: &Value) -> String {
        let mut out = format!("create table inet {TABLE}\n");
        for counter in values(chains)
            .iter()
            .flat_map(|c| c.items("rules"))
            .flat_map(|r| r.items("counter_map"))
        {
            let _ = writeln!(out, "add counter inet {TABLE} {}", counter.s("name"));
        }
        for c in values(chains) {
            let name = c.s("name");
            let _ = writeln!(
                out,
                "add chain inet {TABLE} {name} {{ type {} hook {} priority {}; policy accept; }}",
                c.s("type"),
                c.s("hook"),
                c["priority"]
            );
            for r in c.items("rules") {
                let _ = writeln!(out, "add rule inet {TABLE} {name} {}", self.render(r));
            }
        }
        out
    }
    pub(super) fn script(&self, ip: &str, spec: &[Spec], src: &str, individual: bool) -> String {
        self.batch(&self.chains(ip, spec, src, individual))
    }
    pub(super) fn model(&self, args: &[&str]) -> Value {
        let layout = arg(args, 2);
        let packets = decimal(&env_or("PROKOP_AUTOTUNE_MODEL_PACKETS", ""));
        let spec = if matches!(layout, "tune" | "tune_rules") {
            vec![
                Spec::new("direct", None, slice(0, 2, 0), None),
                Spec::new("candidate", Some(self.queue), slice(1, 2, 0), packets),
            ]
        } else {
            vec![Spec::new(
                "",
                (layout != "direct").then_some(self.queue),
                [FIRST, LAST],
                packets,
            )]
        };
        let src = arg(args, 3);
        let chains = self.chains(
            arg(args, 1),
            &spec,
            if src.is_empty() { "203.0.113.10" } else { src },
            layout == "tune_rules",
        );
        json!({"probe_mark":self.mark_value(),"desync_mark":self.desync_value(),"queue":self.queue,
               "chains":chains,"batch":self.batch(&chains)})
    }
}
