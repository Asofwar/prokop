//! Isolated measurements own a table, a port range and up to eight NFQUEUE
//! listeners. Keep the ownership record until *both* the listeners and the
//! table are gone. A subsequent invocation can finish an interrupted drain.
use super::*;
use std::{collections::BTreeMap, os::unix::fs::DirBuilderExt, process::Child};
mod cleanup;
mod counters;
mod diagnosis;
mod processes;
mod render;
pub(super) mod state;
mod trial;
mod tune;
use processes::Entry;
use render::Spec;
use state::{table, table_state};
pub(super) const TABLE: &str = "ProkopAutotuneProbe";
pub(super) const VERIFY: &str = "ProkopAutotuneVerify";
pub(super) const FIRST: u64 = 61000;
pub(super) const LAST: u64 = 61063;
pub(super) const PORTS: &str = "61000-61063";
const COUNT: u64 = 8;
type Step<T = ()> = std::result::Result<T, &'static str>;

fn progress(phase: &str, mut extra: Value) {
    let path = env_or("PROKOP_AUTOTUNE_PROGRESS", "");
    if !path.is_empty() {
        extra["phase"] = phase.into();
        extra["at"] = now().as_secs().into();
        let _ = private_json(path, &extra);
    }
}
fn status(v: &mut Value, state: &str, reason: &str) {
    v["status"] = state.into();
    v["reason"] = reason.into();
}
fn reject(v: &mut Value, reason: &str) {
    status(v, "refused", reason);
}
fn unavailable(v: &mut Value, why: &str) {
    status(v, "unsupported", "isolation_unavailable");
    v["isolation"]["unavailable"] = why.into();
}
pub(super) struct Trial<'a> {
    pub(super) catalog: catalog::Catalog,
    pub(super) router: &'a Router,
    dir: PathBuf,
    net: PathBuf,
    queue: u64,
    pub(super) prod: String,
    mark: String,
    desync: String,
    pub(super) interrupt: Interrupt,
    trace: bool,
    timeline: Vec<Value>,
    children: Vec<Child>,
}
impl<'a> Trial<'a> {
    pub(super) fn new(router: &'a Router) -> Result<Self> {
        let interrupt = Interrupt::new()?;
        let catalog = catalog::Catalog::load(router)?;
        let c = &catalog.constants;
        Ok(Self {
            prod: c.s("NFT_TABLE_NAME"),
            mark: c.s("NFT_OUTBOUND_MARK"),
            desync: c.s("ZAPRET_DESYNC_MARK"),
            router,
            catalog,
            interrupt,
            dir: guard::dir(),
            net: env_or("PROKOP_AUTOTUNE_PROC_NET", "/proc/net").into(),
            queue: number_env("PROKOP_AUTOTUNE_QUEUE", 4600),
            trace: env_or("PROKOP_AUTOTUNE_TRACE", "") == "1",
            timeline: vec![],
            children: vec![],
        })
    }
    fn work(&self) -> PathBuf {
        self.dir.join("work")
    }
    fn active(&self) -> PathBuf {
        self.dir.join("active.json")
    }
    fn mark_value(&self) -> u32 {
        num(&self.mark).unwrap_or_default()
    }
    fn desync_value(&self) -> u32 {
        num(&self.desync).unwrap_or_default()
    }
    fn event(&mut self, step: &str, event: &str, detail: Value) {
        let t = now();
        let at = format!(
            "{}.{:03}",
            output("date", &["+%H:%M:%S"]).trim(),
            t.subsec_millis()
        );
        let mut e = json!({"step":step,"event":event,"at":at});
        if !detail.is_null() {
            e["detail"] = detail;
        }
        self.timeline.push(e);
    }
    fn checkpoint(&self) -> Step {
        if self.interrupt.stopped() {
            Err("interrupted")
        } else {
            Ok(())
        }
    }
    fn in_range(&self, q: u64) -> bool {
        q >= self.queue && q - self.queue < COUNT
    }
    fn reserved(&self) -> bool {
        let c = &self.catalog.constants;
        ["ZAPRET", "ZAPRET2"].iter().any(|p| {
            let start = c.number(&format!("{p}_QUEUE_BASE"), 0) as u64;
            let size = c.number(&format!("{p}_QUEUE_RANGE_SIZE"), 0) as u64;
            self.queue < start + size && start <= self.queue.saturating_add(COUNT - 1)
        })
    }
    fn initial(&self, tune: bool) -> Value {
        let mut v = json!({"status":"failed","reason":null,"target":null,"contract":null,"timeline":[],"probes":[],"teardown":null,
           "production":null,"cleanup":null,"isolation":{"table":TABLE,"chains":["premark@-152","output@-151","replies@-175"],
           "port_range":PORTS,"probe_mark":self.mark,"desync_mark":self.desync}});
        if tune {
            v["isolation"]["queues"] = Value::Null;
            for k in ["candidates", "excluded", "pruned"] {
                v[k] = json!([]);
            }
            for k in ["schedule", "selected", "confidence"] {
                v[k] = Value::Null;
            }
            v["applied"] = false.into();
        } else {
            v["isolation"]["queue"] = self.queue.into();
            for k in ["candidate", "summary", "counters"] {
                v[k] = Value::Null;
            }
        }
        v
    }
    fn dispatch(&mut self, args: &[&str]) -> Result<Value> {
        let mode = arg(args, 0);
        if mode == "model" {
            return Ok(self.model(args));
        }
        let last = self.queue.saturating_add(COUNT - 1);
        if self.reserved() || last > u16::MAX as u64 {
            return Ok(
                json!({"status":"refused","reason":if last>u16::MAX as u64{"invalid_queue_range"}else{"queue_overlaps_prokop_range"},"queue":self.queue,"queue_last":last}),
            );
        }
        if mode == "status" {
            return Ok(
                json!({"active":self.active().exists(),"table":table_state(TABLE),"queues":self.run_queues(),
                              "orphans":self.orphans().len(),"production":self.snapshot("").1}),
            );
        }
        require(matches!(mode, "cleanup" | "run" | "tune"))?;
        let _lock = match guard::acquire(self.router, true) {
            Ok(l) => l,
            Err(e) => return Ok(guard::refusal(e)),
        };
        if mode == "cleanup" {
            return Ok(self.cleanup(None, None));
        }
        let mut v = self.initial(mode == "tune");
        if mode == "run" {
            self.single(args, &mut v);
        } else {
            self.tune(args, &mut v);
        }
        v["timeline"] = Value::Array(std::mem::take(&mut self.timeline));
        Ok(v)
    }
}
pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let v = Trial::new(router)?.dispatch(args)?;
    let ok = matches!(arg(args, 0), "model" | "status") && v["status"] != "refused"
        || matches!(
            v["status"].as_str(),
            Some("completed" | "clean" | "selected" | "inconclusive")
        );
    println!("{}", json_text(&v));
    Ok(u8::from(!ok))
}
