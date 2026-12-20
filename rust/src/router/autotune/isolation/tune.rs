//! Interleave candidates in rotating order, with a fixed queue and port
//! slice per strategy. Late packets never enter a different strategy.
use super::*;
use counters::{counters, delta, packets, queued};
use trial::Run;
const DIAG: u64 = 4;
struct Settings<'a> {
    diagnose: bool,
    provider: &'a str,
    tier: u64,
    large: Value,
    minimum: u64,
}
impl<'a> Settings<'a> {
    fn parse(input: &'a str) -> std::result::Result<Self, &'a str> {
        let mut cfg = Self {
            diagnose: false,
            provider: "zapret",
            tier: 1,
            large: json!({}),
            minimum: 0,
        };
        let mut bad = None;
        for part in input.split(',').filter(|p| !p.is_empty()) {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            let n = decimal(value).unwrap_or(0);
            match key {
                "diag" => cfg.diagnose = value == "1",
                "path" if policy::valid_path(value) => cfg.large["path"] = value.into(),
                "min_bytes"
                    if value.len() <= 6 && (probe::FLOOR..=probe::MAX_BYTES).contains(&n) =>
                {
                    cfg.large["min_bytes"] = n.into()
                }
                "watch_min_bps" if value.len() <= 9 && policy::rate(value).is_some() => {
                    cfg.minimum = n
                }
                "provider" if matches!(value, "zapret" | "zapret2") => cfg.provider = value,
                "tier" if value.len() == 1 && n > 0 => cfg.tier = n,
                _ => bad = Some(part),
            }
        }
        if cfg.large["path"].is_null() != cfg.large["min_bytes"].is_null() {
            bad = Some("path_and_min_bytes");
        }
        if cfg.minimum > 0 && cfg.large["path"].is_null() {
            bad = Some("missing_object");
        }
        if let Some(part) = bad {
            return Err(part);
        }
        Ok(cfg)
    }
}
struct Slot {
    rank: Value,
    ports: String,
    comment: String,
    queue: Option<u64>,
    probes: Vec<Value>,
    first: Value,
    last: Value,
    pruned: bool,
}
struct Batch<'a> {
    opts: Settings<'a>,
    total: usize,
    order: Vec<String>,
    schedule: Vec<Vec<String>>,
    entries: BTreeMap<u64, Entry>,
    slots: BTreeMap<String, Slot>,
    rules: Vec<Spec>,
}
impl Trial<'_> {
    fn candidates(&self, list: &str, opts: &Settings<'_>, v: &mut Value) -> Vec<Value> {
        let requested = if list.is_empty() {
            self.catalog
                .entries
                .iter()
                .filter(|c| c["provider"] == opts.provider && c["tier"] == opts.tier)
                .map(|c| c.s("id"))
                .collect()
        } else {
            list.split(',')
                .map(|s| s.trim().to_owned())
                .collect::<Vec<_>>()
        };
        let mut ids = std::collections::HashSet::new();
        let mut supported = vec![];
        for id in std::iter::once(String::from("direct")).chain(requested) {
            if id.is_empty() || !ids.insert(id.clone()) {
                continue;
            }
            let checked = self
                .catalog
                .find(&id)
                .map(|entry| self.catalog.validate(entry));
            let reason = match checked {
                None => "unknown_candidate".into(),
                Some(c) if c["state"] != "supported" => c.s("reason"),
                Some(c) if c["protocol"] != "tcp" => "protocol_unsupported".into(),
                Some(c) if id != "direct" && c["provider"] != opts.provider => {
                    "provider_mismatch".into()
                }
                Some(c) => {
                    supported.push(c);
                    continue;
                }
            };
            array(&mut v["excluded"]).push(json!({"id":id,"supported":false,"reason":reason}));
        }
        supported.sort_by_key(|c| {
            (
                if c["id"] == "direct" {
                    -1
                } else {
                    c.number("rank", 0)
                },
                c.s("id"),
            )
        });
        supported
    }
    fn plan<'a>(&self, args: &[&'a str], v: &mut Value) -> Step<Batch<'a>> {
        let opts = Settings::parse(arg(args, 6)).map_err(|part| {
            v["option"] = part.into();
            "invalid_options"
        })?;
        let list = arg(args, 4);
        v["provider"] = opts.provider.into();
        v["tier"] = list.is_empty().then_some(opts.tier).into();
        if !opts.large["path"].is_null() {
            v["large_object"] = opts.large.clone();
        }
        v["clock"] = diagnostics::clock::status();
        if v["clock"]["state"] == "unsynced" {
            return Err("clock_unsynced");
        }
        let raw = arg(args, 2);
        let max = raw.strip_prefix("max:");
        let requested = match max.unwrap_or(raw) {
            "" => select::MIN,
            s => s.parse().unwrap_or_default(),
        };
        v["probes_requested"] = requested.into();
        if !(select::MIN..=select::MAX).contains(&requested) {
            return Err("invalid_probe_count");
        }
        let supported = self.candidates(list, &opts, v);
        let n = supported
            .iter()
            .filter(|c| !c.s("nfqws_opt").is_empty())
            .count();
        if n == 0 {
            return Err("no_supported_dpi_candidate");
        }
        if n > COUNT as usize {
            return Err("too_many_candidates");
        }
        let reserve = if opts.diagnose { DIAG } else { 0 };
        let size = (LAST - FIRST + 1 - reserve) as usize / supported.len();
        let rounds = if max.is_some() {
            requested.min(size)
        } else {
            requested
        };
        if !(select::MIN..=size).contains(&rounds) {
            return Err("too_many_probes");
        }
        v["probes_per_candidate"] = rounds.into();
        let enabled = self.enabled();
        let mut batch = Batch {
            opts,
            order: vec![],
            entries: BTreeMap::new(),
            slots: BTreeMap::new(),
            rules: vec![],
            total: rounds * supported.len(),
            schedule: vec![],
        };
        let slices = &mut v["isolation"]["port_slices"];
        for (i, c) in supported.iter().enumerate() {
            let id = c.s("id");
            let range = render::slice(i, supported.len(), reserve);
            let ports = format!("{}-{}", range[0], range[1]);
            let q =
                (!c.s("nfqws_opt").is_empty()).then_some(self.queue + batch.entries.len() as u64);
            if let Some(q) = q {
                batch.entries.insert(q, self.entry(c, q, false));
            }
            let limit = if enabled && q.is_some() {
                providers::queue::limits(&c.s("provider"), &c.s("nfqws_opt")).tcp
            } else {
                None
            };
            let spec = Spec::new(&id, q, range, limit);
            slices[&id] = ports.clone().into();
            batch.slots.insert(
                id.clone(),
                Slot {
                    rank: c["rank"].clone(),
                    ports,
                    queue: q,
                    comment: spec.comment.clone(),
                    probes: vec![],
                    first: Value::Null,
                    last: Value::Null,
                    pruned: false,
                },
            );
            batch.order.push(id);
            batch.rules.push(spec);
        }
        if batch.opts.diagnose {
            slices["diag"] = format!("{}-{LAST}", LAST - DIAG + 1).into();
            batch
                .rules
                .push(Spec::new("diag", None, [LAST - DIAG + 1, LAST], None));
        }
        v["isolation"]["queues"] = json!(batch.entries.keys().collect::<Vec<_>>());
        batch.schedule = select::schedule(&batch.order, rounds);
        v["schedule"] = json!(batch.schedule);
        Ok(batch)
    }
    pub(super) fn tune(&mut self, args: &[&str], v: &mut Value) {
        let mut batch = match self.plan(args, v) {
            Ok(b) => b,
            Err(why) => {
                reject(v, why);
                return;
            }
        };
        progress("preparing", batch.progress(0));
        let Some(run) = self.preflight(v, arg(args, 1), arg(args, 3), arg(args, 5), true) else {
            return;
        };
        let active = json!({"table":TABLE,"nfqws":batch.entries.values().map(Entry::record).collect::<Vec<_>>(),"ip":run.ip});
        let result = self
            .begin(v, &active, &batch.rules, false)
            .and_then(|_| batch.measure(self, v, &run));
        progress(
            "cleaning",
            json!({"done":v.items("probes").len(),"total":batch.total}),
        );
        if self.finish(v, run, &active, result, true) {
            let measured = batch
                .order
                .iter()
                .map(|id| {
                    let slot = &batch.slots[id];
                    json!({"candidate":{"id":id,"rank":slot.rank},"probes":slot.probes})
                })
                .collect::<Vec<_>>();
            let Value::Object(evaluation) = select::evaluate(&measured) else {
                return;
            };
            for (k, value) in evaluation {
                v[k] = value;
            }
        }
    }
}

impl Batch<'_> {
    fn progress(&self, done: usize) -> Value {
        json!({"done":done,"total":self.total,"candidates":self.order.len()})
    }
    fn measure(&mut self, t: &mut Trial<'_>, v: &mut Value, run: &Run) -> Step {
        if self.opts.diagnose {
            progress("diagnosing", self.progress(0));
            let d = t.diagnose(
                run,
                &v["isolation"]["port_slices"].s("diag"),
                &self.opts.large,
            )?;
            t.event("T1d", "diagnosis", json!({"type":d["type"]}));
            v["block"] = d;
            match v["block"]["type"].as_str() {
                Some("ip_block") => return Err("ip_blocked"),
                Some("clock_problem") => return Err("clock_problem"),
                _ => {}
            }
        }
        let mut pids = json!({});
        for (q, e) in &self.entries {
            t.checkpoint()?;
            let (pid, _) = t.start(e)?;
            pids[q.to_string()] = pid.into();
        }
        t.event("T2", "temporary nfqws started", pids);
        t.event(
            "T3",
            "measurement begins",
            json!({"rounds":self.schedule.len(),"candidates":self.order}),
        );
        progress("measuring", self.progress(0));
        for slot in self.slots.values_mut() {
            if let Some(q) = slot.queue {
                slot.first = t.listener(q);
                slot.last = slot.first.clone();
            }
        }
        let initial = counters().ok_or("counters_unavailable")?;
        let mut prev = initial.clone();
        for (r, round) in self.schedule.iter().enumerate() {
            let mut reachable = false;
            for id in round {
                t.checkpoint()?;
                let remaining = self.schedule.len() - r;
                let slot = self.slots.get_mut(id).ok_or("unknown_candidate")?;
                if slot.pruned {
                    continue;
                }
                if id != "direct" && select::settled_failed(&slot.probes, remaining) {
                    slot.pruned = true;
                    array(&mut v["pruned"]).push(id.clone().into());
                    self.total -= remaining;
                    continue;
                }
                let synack = format!("synack:{id}");
                packets(&prev, &slot.comment)?;
                packets(&prev, &synack)?;
                let mut opts = self.opts.large.clone();
                opts["host"] = run.host.clone().into();
                opts["ip"] = run.ip.clone().into();
                opts["port_range"] = slot.ports.clone().into();
                let mut p = probe::run(&opts);
                let after = counters().ok_or("counters_unavailable")?;
                if p["class"] == "local_port_unavailable" {
                    return Err("local_port_unavailable");
                }
                probe::handshake(&mut p, Some(delta(&prev, &after, &synack)?));
                if self.opts.minimum > 0 {
                    let app = watch::judge(&p, self.opts.minimum);
                    if app["status"] == "unknown" {
                        return Err("application_unverified");
                    }
                    if app["status"] == "failure" && p["class"] == "success" {
                        p["class"] = app["reason"].clone();
                    }
                }
                let matched = delta(&prev, &after, &slot.comment)?;
                prev = after;
                p["round"] = (r + 1).into();
                p["candidate"] = id.clone().into();
                p["port_range"] = slot.ports.clone().into();
                p["rule_packets"] = matched.into();
                if let Some(q) = slot.queue {
                    let current = t.listener(q);
                    self.entries[&q].status()?;
                    let seen = queued(&slot.last, &current).ok_or("candidate_bypassed")?;
                    if seen < matched {
                        return Err("candidate_bypassed");
                    }
                    p["queued"] = seen.into();
                    slot.last = current;
                }
                reachable |= p["connect"] == "ok";
                slot.probes.push(p.clone());
                array(&mut v["probes"]).push(p);
                progress("measuring", self.progress(v.items("probes").len()));
            }
            if !reachable {
                v["unreachable_round"] = (r + 1).into();
                return Err("target_unreachable");
            }
        }
        let end = counters().ok_or("counters_unavailable")?;
        for slot in self.slots.values() {
            if let Some(q) = slot.queue {
                self.entries[&q].status()?;
                if queued(&slot.first, &t.listener(q)).ok_or("candidate_bypassed")?
                    < delta(&initial, &end, &slot.comment)?
                {
                    return Err("candidate_bypassed");
                }
            }
        }
        t.event(
            "T5",
            "measurement done",
            json!({"probes":v.items("probes").len()}),
        );
        Ok(())
    }
}
