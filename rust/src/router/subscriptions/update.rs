use super::*;
use crate::subscription::content::{prepare_cache, Prepared};
use metadata::count;
use storage::{file, Identity};

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Status {
    Updated = 0,
    Failed = 1,
    Same = 2,
    Skip = 3,
    Superseded = 4,
    Limited = 5,
}
impl Status {
    fn success(self) -> bool {
        matches!(self, Self::Updated | Self::Same)
    }
}
#[derive(Default)]
struct Summary {
    updated: usize,
    failed: usize,
    same: usize,
    superseded: usize,
    limited: usize,
}
impl Summary {
    fn record(&mut self, s: Status) {
        match s {
            Status::Updated => self.updated += 1,
            Status::Failed => self.failed += 1,
            Status::Same => self.same += 1,
            Status::Superseded => self.superseded += 1,
            Status::Limited => self.limited += 1,
            Status::Skip => (),
        }
    }
    fn status(&self) -> Status {
        if self.updated > 0 {
            Status::Updated
        } else if self.failed > 0 {
            Status::Failed
        } else if self.superseded > 0 {
            Status::Superseded
        } else if self.limited > 0 && self.same == 0 {
            Status::Limited
        } else {
            Status::Same
        }
    }
    fn text(&self) -> String {
        let mut labels = vec![];
        for (n, one, many) in [
            (self.updated, "source updated", "sources updated"),
            (self.same, "source unchanged", "sources unchanged"),
            (self.failed, "source failed", "sources failed"),
            (self.limited, "source paused", "sources paused"),
        ] {
            if n > 0 {
                labels.push(count(n, one, many));
            }
        }
        if labels.is_empty() {
            "no subscription sources checked".into()
        } else {
            labels.join(", ")
        }
    }
}

fn due(section: &Value, path: &Path) -> std::result::Result<bool, ()> {
    let value = state::signature::interval(section, true);
    if value.is_empty() {
        return Ok(false);
    }
    let Some(interval) = update_seconds(&value) else {
        log(
            "error",
            &format!(
                "Invalid subscription_update_interval value for rule '{}': {value}",
                section.s(".name")
            ),
        );
        return Err(());
    };
    due_at(timestamp(), decimal(&head(path)), Some(interval)).ok_or(())
}

fn number(s: &str) -> Option<usize> {
    decimal(s)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0)
}

pub(super) struct Outcome {
    pub status: Status,
    pub meta: Value,
}
impl Outcome {
    fn empty(status: Status) -> Self {
        Self {
            status,
            meta: Value::Null,
        }
    }
}

fn prepare(
    body: &Path,
    headers: &Path,
    previous: Value,
    scheduled: bool,
    candidate: &Path,
) -> Option<Prepared> {
    let output = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(candidate)
        .ok()?;
    match prepare_cache(
        body,
        headers,
        previous,
        scheduled,
        download::limit(),
        output,
    ) {
        Ok(result) => Some(result),
        Err(crate::Error::TooLarge) => {
            log(
                "warn",
                &format!(
                    "Subscription content unpacks to more than {} bytes; ignored",
                    download::limit()
                ),
            );
            None
        }
        Err(_) => None,
    }
}
impl Session<'_> {
    fn pull(&self, p: &Profile, proxy: &str) -> Result<Outcome> {
        let id = &p.id;
        let name = &p.name;
        let tmp = &self.dirs.tmp;
        let stored = file(tmp, id, "json");
        let explicit = !p.expected.agent.is_empty();
        let preferred = read(file(tmp, id, "user_agent"));
        let limited = |seconds| {
            log("warn",&format!("The provider of subscription source {} for rule '{name}' limits requests (HTTP 429); no automatic requests for the next {seconds} s",p.index));
            Ok(Outcome::empty(Status::Limited))
        };
        let left = self.paused(p, self.manual);
        if left > 0 {
            return limited(left);
        }
        for (i, request) in self.client.requests(p, &preferred).into_iter().enumerate() {
            let temp = |kind| {
                Temp(
                    file(tmp, id, &format!("{kind}.{}", stamp()))
                        .to_string_lossy()
                        .into_owned(),
                )
            };
            let raw = temp("download");
            let headers = temp("response");
            let candidate = temp("normalized");
            let path = Path::new(&candidate.0);
            let body = Path::new(&raw.0);
            let heads = Path::new(&headers.0);
            let status = self.client.fetch(&request, proxy, &p.headers, body, heads);
            match status {
                0 => self.resume(p),
                pause::LIMITED => {
                    self.pause(p);
                    return limited(self.paused(p, false));
                }
                6 => {
                    log("warn",&format!("Subscription download failed for rule '{name}' because the subscription host could not be resolved; compatibility retries skipped"));
                    break;
                }
                _ => {
                    if explicit {
                        log("warn",&format!("Subscription download failed for rule '{name}' with the configured request profile"));
                    } else {
                        log("warn",&format!("Subscription download attempt {} failed for rule '{name}'; trying another compatibility profile",i+1));
                    }
                    continue;
                }
            }
            let prepared = prepare(body, heads, read_json(&stored), self.scheduled, path);
            if prepared.as_ref().is_some_and(|v| v.decoded) {
                log(
                    "info",
                    &format!("Decoded gzip-compressed subscription body for rule '{name}'"),
                );
            }
            let hidden = prepared.as_ref().map_or(0, |v| v.placeholders);
            let Some(data) = prepared.filter(|v| v.valid) else {
                if hidden > 0 {
                    log("warn",&format!("Subscription for rule '{name}' returned only {} with address 0.0.0.0 or ::, no servers; it has probably expired or run out of traffic",count(hidden,"placeholder entry","placeholder entries")));
                }
                if explicit {
                    log("error",&format!("Downloaded subscription for rule '{name}' is invalid with the configured request profile"));
                } else {
                    log("warn",&format!("Downloaded subscription for rule '{name}' is invalid; trying another compatibility profile"));
                }
                continue;
            };
            if !p.still_current(self.router) {
                log("warn",&format!("Subscription source settings changed while updating rule '{name}'; discarding superseded download"));
                return Ok(Outcome::empty(Status::Superseded));
            }
            let same = cache::same_bytes(path, &stored);
            let (status, report) = if same || data.unchanged {
                (
                    Status::Same,
                    if same {
                        "unchanged"
                    } else {
                        "runtime-unchanged"
                    },
                )
            } else {
                (Status::Updated, "imported")
            };
            self.dirs.publish(
                id,
                if status == Status::Same {
                    &stored
                } else {
                    path
                },
                &request,
            )?;
            if self
                .dirs
                .persist(id, &stored, &request, &data.metadata)
                .is_err()
            {
                log(
                    "warn",
                    &format!("Failed to persist last working subscription cache for source '{id}'"),
                );
            }
            let meta = if metadata::extra(&data.metadata) {
                data.metadata
            } else if Identity::load(&self.dirs.flash, id) == request {
                read_json(self.dirs.flash_meta(id))
            } else {
                Value::Null
            };
            let stats = metadata::stat_text(data.added, data.skipped, data.placeholders);
            log(
                "info",
                &metadata::summary(name, &p.index.to_string(), &stats, report),
            );
            return Ok(Outcome { status, meta });
        }
        if explicit {
            log("error",&format!("Configured subscription request profile for rule '{name}' did not produce valid proxy entries"));
        } else {
            log("error",&format!("No compatible subscription request profile produced valid proxy entries for rule '{name}'"));
        }
        Ok(Outcome::empty(Status::Failed))
    }
    pub(super) fn refresh(&self, p: &Profile, phase: &str) -> Outcome {
        let Some(proxy) = self.proxy(p, phase) else {
            return Outcome::empty(Status::Failed);
        };
        self.pull(p, &proxy).unwrap_or_else(|_| {
            log(
                "warn",
                &format!("Failed to store subscription for rule '{}'", p.name),
            );
            Outcome::empty(Status::Failed)
        })
    }
    fn fetch_source(&self, name: &str, index: usize, source: &Value, phase: &str) -> Outcome {
        match Profile::parse(name, index, source) {
            Ok(profile) => {
                self.cached(&profile);
                self.refresh(&profile, phase)
            }
            Err(Failure(_, error)) => {
                log(
                    "error",
                    &format!("Invalid subscription URL in rule '{name}': {error}"),
                );
                Outcome::empty(Status::Failed)
            }
        }
    }
    pub(super) fn update_one(&self, args: &[&str]) -> Result<u8> {
        self.dirs.ensure()?;
        let name = arg(args, 0);
        let index = number(arg(args, 1)).ok_or_else(failed)?;
        let list = sources(self.find(name));
        let Some(source) = list.get(index - 1).filter(|v| v["id"] == arg(args, 2)) else {
            return Ok(Status::Superseded as u8);
        };
        let outcome = self.fetch_source(name, index, source, field_or(args, 3, "runtime"));
        let metadata = arg(args, 4);
        if !metadata.is_empty() {
            if metadata::extra(&outcome.meta) {
                private_json(metadata, &outcome.meta)?;
            } else {
                remove_file(metadata);
            }
        }
        Ok(outcome.status as u8)
    }
}

impl Session<'_> {
    fn check_due(&self, section: &Value) -> std::result::Result<bool, ()> {
        due(
            section,
            &file(&self.dirs.updates, &section.s(".name"), "timestamp"),
        )
    }
    fn update(&self, section: &Value, force: bool, selected: Option<usize>) -> Result<Status> {
        if !subscription(section) {
            return Ok(if selected.is_some() {
                Status::Failed
            } else {
                Status::Skip
            });
        }
        let name = section.s(".name");
        require(safe(&name))?;
        if !force {
            match self.check_due(section) {
                Ok(false) => return Ok(Status::Skip),
                Err(()) => return Ok(Status::Failed),
                Ok(true) => (),
            }
        }
        self.dirs.ensure()?;
        let list = sources(section);
        let status = if let Some(index) = selected {
            let Some(entry) = list.get(index - 1) else {
                log(
                    "info",
                    &format!("Subscription source '{index}' was not found for rule '{name}'"),
                );
                return Ok(Status::Failed);
            };
            log(
                "info",
                &format!("Updating subscription source {index} for rule '{name}'"),
            );
            let outcome = self.fetch_source(&name, index, entry, "runtime");
            if outcome.status.success() {
                self.dirs.meta(&name).update(
                    &self.dirs.legacy_meta(&name),
                    index,
                    &source_id(&name, index),
                    outcome.meta,
                )?;
            } else if outcome.status == Status::Superseded {
                log("info",&format!("Subscription source '{index}' update for rule '{name}' was superseded by newer URLs"));
            } else {
                log(
                    "info",
                    &format!("Failed to download subscription source '{index}' for rule '{name}'"),
                );
            }
            outcome.status
        } else {
            log("info", &format!("Updating subscriptions for rule '{name}'"));
            let mut summary = Summary::default();
            let mut items = vec![];
            for (i, source) in list.iter().enumerate() {
                let index = i + 1;
                let id = source_id(&name, index);
                if !force && !source.on("update_enabled") {
                    // A scheduled refresh must not erase another provider's
                    // dashboard entry when that source is manual-only.
                    items.extend(self.dirs.cached_metadata(&name, index, &id));
                    continue;
                }
                let outcome = self.fetch_source(&name, index, source, "runtime");
                summary.record(outcome.status);
                if outcome.status.success() {
                    items.extend(metadata::attach(outcome.meta, index, &id));
                } else if matches!(outcome.status, Status::Failed | Status::Limited) {
                    items.extend(self.dirs.cached_metadata(&name, index, &id));
                }
            }
            if summary.superseded == 0 {
                self.dirs.meta(&name).set(items)?;
            }
            let prefix = format!("Subscription update for rule '{name}'");
            match summary.status() {
                Status::Updated => log("info", &format!("{prefix} completed: {}", summary.text())),
                Status::Same => log(
                    "info",
                    &format!(
                        "{prefix} completed: no changes ({})",
                        count(summary.same, "source checked", "sources checked")
                    ),
                ),
                Status::Superseded => {
                    log("info", &format!("{prefix} was superseded by newer URLs"))
                }
                Status::Limited => log("info", &format!("{prefix} postponed: {}", summary.text())),
                _ => log("warn", &format!("{prefix} failed: {}", summary.text())),
            }
            let failed = summary.failed + summary.limited;
            if failed > 0 {
                let label = section.s("label");
                let _ = notify::enqueue(
                    self.router,
                    "subscription",
                    json!({
                        "kind":"subscription_failed","section":name,"name":if label.is_empty(){&name}else{&label},
                        "failed":failed,"total":list.len()
                    }),
                );
            }
            summary.status()
        };
        if status.success() {
            if let Some(now) = timestamp() {
                replace(
                    &file(&self.dirs.updates, &name, "timestamp"),
                    format!("{now}\n").as_bytes(),
                    0o600,
                )?;
            }
        }
        Ok(status)
    }
    pub(super) fn update_section(&self, section: &Value, force: bool) -> Result<u8> {
        Ok(self.update(section, force, None)? as u8)
    }
    pub(super) fn request(&self, target: &str, index: &str) -> Result<()> {
        let mut summary = Summary::default();
        if target.is_empty() {
            for section in self.sections() {
                summary.record(self.update(section, !self.scheduled, None)?);
            }
        } else if !index.is_empty() && number(index).is_none() {
            log(
                "error",
                &format!("Invalid subscription source index for rule '{target}'"),
            );
            summary.record(Status::Failed);
        } else {
            summary.record(self.update(self.find(target), !self.scheduled, number(index))?);
        }
        println!(
            "{}\t{}\t{}\t{}",
            summary.updated,
            summary.failed + summary.limited,
            summary.same,
            summary.superseded
        );
        Ok(())
    }
    fn preferred(&self, p: &Profile) -> String {
        let runtime = read(file(&self.dirs.tmp, &p.id, "user_agent"));
        for dir in [&self.dirs.tmp, &self.dirs.flash] {
            if !valid(&read_json(file(dir, &p.id, "json"))) {
                continue;
            }
            let current = Identity::load(dir, &p.id);
            if p.expected
                .equivalent(&current, &self.client, self.client.agent())
            {
                return current.agent;
            }
            if dir == &self.dirs.tmp {
                return String::new();
            }
        }
        runtime
    }
    fn prefetch_one(&self, p: &Profile, dir: &Path, list: &mut Vec<Value>) {
        let proxy = self.service_proxy(p);
        if !proxy.is_empty() && !self.running() {
            return;
        }
        let paused = self.paused(p, self.manual) > 0;
        for request in self.client.requests(p, &self.preferred(p)) {
            let i = list.len() + 1;
            let body = format!("response-{i}");
            let headers = format!("headers-{i}");
            let path = dir.join(&body);
            let head = dir.join(&headers);
            let status = if paused {
                pause::LIMITED
            } else {
                self.client
                    .fetch(&request, &proxy, &p.headers, &path, &head)
            };
            list.push(json!({
                "url":request.url,"proxy":proxy,"user_agent":request.agent,"hwid":request.hwid,
                "request_headers":request.hash,"status":status,
                "body":if status==0{&body}else{""},
                "headers":if status==0&&nonempty(&head){&headers}else{""}
            }));
            if status == pause::LIMITED {
                self.pause(p);
            }
            if matches!(status, 6 | pause::LIMITED) {
                break;
            }
            if status != 0 {
                continue;
            }
            let temp = Temp(
                dir.join(format!("normalized-{i}-{}", stamp()))
                    .to_string_lossy()
                    .into_owned(),
            );
            if prepare(&path, &head, Value::Null, false, Path::new(&temp.0))
                .is_some_and(|v| v.valid)
            {
                break;
            }
        }
    }
    pub(super) fn prefetch(
        &self,
        force: bool,
        target: &str,
        index: &str,
        dir: &Path,
    ) -> Result<()> {
        require(dir.is_dir())?;
        let selected = number(index);
        let mut list = vec![];
        if selected.is_some() || index.is_empty() {
            for section in self.sections().iter().filter(|s| subscription(s)) {
                let name = section.s(".name");
                if (!target.is_empty() && name != target)
                    || (!force && self.check_due(section) != Ok(true))
                {
                    continue;
                }
                for (i, source) in sources(section).iter().enumerate() {
                    if selected.map_or(!force && !source.on("update_enabled"), |n| n != i + 1) {
                        continue;
                    }
                    if let Ok(profile) = Profile::parse(&name, i + 1, source) {
                        self.prefetch_one(&profile, dir, &mut list);
                    }
                }
            }
        }
        private_json(dir.join("index.json"), &Value::Array(list))?;
        Ok(())
    }
}
