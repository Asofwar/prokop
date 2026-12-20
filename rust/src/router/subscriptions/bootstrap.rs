//! Cold-start order: local/manual sources first, download-only sections
//! wait for the independent sing-box proxy. Keep the update lock out of
//! the reload request to avoid a cycle with the lifecycle lock.
use super::*;
use update::Status;

fn provider(action: &str) -> bool {
    match action {
        "byedpi" => executable(env_or("BYEDPI_BIN", "/usr/bin/ciadpi")),
        "zapret" => executable(env_or("ZAPRET_PROVIDER_NFQWS_BIN", "/opt/zapret/nfq/nfqws")),
        "zapret2" => executable(env_or(
            "ZAPRET2_PROVIDER_NFQWS2_BIN",
            "/opt/zapret2/nfq2/nfqws2",
        )),
        _ => false,
    }
}
impl Session<'_> {
    fn usable(&self, section: &Value) -> bool {
        self.current(
            section,
            &self.dirs.tmp,
            &self.dirs.flash,
            self.client.agent(),
        )
    }
    fn ready(&self, name: &str, blocked: &[String]) -> bool {
        if name.is_empty() || blocked.iter().any(|s| s == name) {
            return false;
        }
        let section = self.find(name);
        if !section.flag("enabled", true) {
            return false;
        }
        let action = section.s("action");
        if connection(&action) {
            manual(section) || self.usable(section)
        } else {
            provider(&action)
        }
    }
    fn waits(&self, name: &str) -> bool {
        let section = self.find(name);
        let list = sources(section);
        !manual(section)
            && !list.is_empty()
            && list.iter().all(|source| {
                let target = source.s("download_section");
                target != name && self.ready(&target, &[])
            })
    }
    pub(super) fn service_proxy(&self, profile: &Profile) -> String {
        let target = &profile.through;
        if target.is_empty() || target == &profile.name {
            return String::new();
        }
        let Some(index) = self.targets.iter().position(|s| s == target) else {
            return String::new();
        };
        let port =
            number_env("SB_SERVICE_MIXED_INBOUND_PORT", 4534).saturating_add(2 + index as u64);
        format!(
            "{}:{port}",
            env_or("SB_SERVICE_MIXED_INBOUND_ADDRESS", "127.0.0.1")
        )
    }
    pub(super) fn proxy(&self, profile: &Profile, phase: &str) -> Option<String> {
        let address = self.service_proxy(profile);
        let name = &profile.name;
        let target = &profile.through;
        if self.list_proxy_only {
            if address.is_empty() {
                log("warn",&format!("Subscription source for rule '{name}' does not download through another rule; the temporary sing-box of the list download cannot fetch it"));
                return None;
            }
            return Some(address);
        }
        if address.is_empty() {
            return Some(address);
        }
        if !self.running() {
            if phase == "startup" && self.waits(name) {
                log("info",&format!("Subscription source for rule '{name}' downloads via rule '{target}' once sing-box runs; it is not downloaded directly"));
                return None;
            }
            let reason = if phase == "startup" {
                "that rule cannot carry it before sing-box starts or the rule has other sources; downloading it directly during startup"
            } else {
                "sing-box service proxy is not running; downloading it directly"
            };
            log("warn",&format!("Subscription source for rule '{name}' is configured to download via rule '{target}', but {reason}"));
            return Some(String::new());
        }
        log(
            "debug",
            &format!("Downloading subscription for rule '{name}' via service proxy {address}"),
        );
        Some(address)
    }
    pub(super) fn prepare(&self, phase: &str, prepared: bool, no_refresh: bool) -> Result<u8> {
        if phase == "runtime" && prepared && !Keep::missing(self.sections(), &self.dirs.sections) {
            println!();
            return Ok(0);
        }
        self.dirs.ensure()?;
        self.dirs.prune(self.sections());
        let mut blocked = Vec::new();
        let mut invalid = false;
        for section in self.sections().iter().filter(|s| subscription(s)) {
            let name = section.s(".name");
            require(safe(&name))?;
            let list = sources(section);
            let mut items = vec![];
            let mut ready = 0;
            for (i, entry) in list.iter().enumerate() {
                let index = i + 1;
                let p = match Profile::parse(&name, index, entry) {
                    Ok(p) => p,
                    Err(Failure(_, message)) => {
                        log(
                            "error",
                            &format!("Invalid subscription source for rule '{name}': {message}"),
                        );
                        invalid = true;
                        continue;
                    }
                };
                if self.cached(&p) {
                    items.extend(self.dirs.cached_metadata(&name, index, &p.id));
                    ready += 1;
                } else if no_refresh {
                    log("warn",&format!("No current subscription cache for rule '{name}' source '{index}'; skipping refresh during scoped runtime rebuild"));
                } else {
                    let outcome = self.refresh(&p, phase);
                    if matches!(outcome.status, Status::Updated | Status::Same) {
                        items.extend(metadata::attach(outcome.meta, index, &p.id));
                        ready += 1;
                    } else {
                        log(
                            "warn",
                            &format!("No usable subscription cache for rule '{name}'"),
                        );
                    }
                }
            }
            if ready == 0 {
                if manual(section) {
                    log("warn",&format!("All subscription sources for rule '{name}' are unavailable; starting with manual proxy links only"));
                } else {
                    let why = if phase == "startup" {
                        "checking whether startup can be bootstrapped through the selected proxy/VPN rule"
                    } else {
                        "fast runtime generation cannot use this rule"
                    };
                    log("warn",&format!("No usable subscription cache for rule '{name}' and no manual proxy links are configured; {why}"));
                    blocked.push(name.clone());
                }
            } else if ready < list.len() {
                log("warn",&format!("Skipping unavailable subscription source(s) for rule '{name}'; using available outbounds"));
            }
            self.dirs.meta(&name).set(items)?;
        }
        if invalid {
            return Ok(1);
        }
        if blocked.is_empty() {
            println!();
            return Ok(0);
        }
        if phase == "startup"
            && blocked.iter().all(|name| {
                sources(self.find(name))
                    .iter()
                    .any(|v| self.ready(&v.s("download_section"), &blocked))
            })
        {
            let names = blocked.join(" ");
            log("warn",&format!("Starting temporarily without subscription-only rule(s): {names}. They will be retried through the service proxy after sing-box starts"));
            println!("{names}");
            return Ok(0);
        }
        for name in blocked {
            log("error",&format!("No usable subscription cache for rule '{name}' and no manual proxy links are configured; startup cannot continue"));
        }
        Ok(1)
    }
    fn retry(&self, list: &str) -> Result<(String, String)> {
        let mut ok = vec![];
        let mut rest = vec![];
        for name in list.split_ascii_whitespace() {
            if ok.contains(&name) || rest.contains(&name) {
                continue;
            }
            let section = self.find(name);
            if !subscription(section) {
                log("warn",&format!("Deferred subscription rule '{name}' no longer has subscription proxy sources; removing it from bootstrap retry list"));
                ok.push(name);
                continue;
            }
            log(
                "info",
                &format!("Retrying deferred subscription rule '{name}' through the service proxy"),
            );
            if matches!(self.update_section(section, true)?, 0 | 2) {
                ok.push(name);
            } else if self.usable(section) {
                log("warn",&format!("Deferred subscription rule '{name}' has a usable cache after retry despite partial update errors"));
                ok.push(name);
            } else {
                rest.push(name);
                log("warn",&format!("Deferred subscription rule '{name}' is still unavailable; keeping it disabled for this startup"));
            }
        }
        Ok((ok.join(" "), rest.join(" ")))
    }
}

const DEFERRED: &str = "deferred-bootstrap-worker";
const REASON: &str = "subscription_deferred_recovery";
fn start(worker: &process::Worker<'_>, dirs: &Paths, list: &str) -> Result<()> {
    if list.is_empty() {
        return Ok(());
    }
    dirs.ensure()?;
    if let Some(pid) = worker.running(DEFERRED) {
        log(
            "debug",
            &format!("Subscription bootstrap retry worker is already running with PID {pid}"),
        );
    } else {
        worker.start_with(DEFERRED, &[list])?;
        log(
            "info",
            &format!("Started subscription bootstrap retry worker for rule(s): {list}"),
        );
    }
    Ok(())
}
fn retry_loop(router: &Router, list: &str) -> Result<()> {
    let mut remaining = list.to_string();
    let lock = runtime_file(
        "PROKOP_SUBSCRIPTION_UPDATE_LOCK_DIR",
        "subscription-update.lock",
    );
    let pid = my_pid();
    while !remaining.is_empty() {
        quiet("sleep", &["30"]);
        let session = Session::new(router, Paths::new(), "")?;
        if !session.running() {
            log(
                "warn",
                "Stopping subscription bootstrap retry worker because sing-box is not running",
            );
            break;
        }
        session.dirs.ensure()?;
        if !session.state(&["acquire-runtime-dir-lock", &lock, &pid]) {
            log("debug","Subscription bootstrap retry skipped because another subscription update is running");
            continue;
        }
        let result = session.retry(&remaining);
        session.state(&["release-runtime-dir-lock", &lock, &pid]);
        let (recovered, rest) = result?;
        if !recovered.is_empty() {
            log(
                "info",
                &format!("Recovered deferred subscription rule(s): {recovered}; reloading Prokop"),
            );
            quiet(&service_init(), &["reload", REASON]);
        }
        remaining = rest;
    }
    Ok(())
}

pub(super) fn action(router: &Router, mode: &str, list: &str, dirs: Paths) -> Result<u8> {
    let worker = process::Worker::new(
        router,
        MODULE,
        "PROKOP_SUBSCRIPTION_CACHE_UC",
        "PROKOP_SUBSCRIPTION_BOOTSTRAP_RETRY_PID_FILE",
        "subscription-bootstrap-retry.pid",
    );
    let list = list.trim();
    match mode {
        "start-deferred-bootstrap-worker" => start(&worker, &dirs, list)?,
        "stop-deferred-bootstrap-worker" => {
            if worker.stop_action(DEFERRED, false) {
                log("info", "Stopped subscription bootstrap retry worker");
            }
        }
        DEFERRED => {
            let result = retry_loop(router, list);
            worker.remove_own_record();
            result?;
        }
        _ if !list.is_empty() => {
            let session = Session::new(router, dirs, "")?;
            log("info",&format!("Waiting for sing-box service proxy before retrying deferred subscription rule(s): {list}"));
            for _ in 0..10 {
                if session.running() {
                    let (recovered, remaining) = session.retry(list)?;
                    if !recovered.is_empty() {
                        log("info",&format!("Recovered deferred subscription rule(s): {recovered}; scheduling Prokop reload"));
                        session.state(&[
                            "mark-pending-reload",
                            &runtime_file("PROKOP_PENDING_RELOAD_FILE", "reload.pending"),
                            REASON,
                        ]);
                    }
                    if !remaining.is_empty() {
                        log("warn",&format!("Some deferred subscription rule(s) are still disabled for this startup: {remaining}"));
                        start(&worker, &session.dirs, &remaining)?;
                    }
                    return Ok(0);
                }
                pause();
            }
            log("warn","sing-box service proxy did not become ready in time; deferred subscription rule(s) will remain disabled until the next successful subscription update");
            start(&worker, &session.dirs, list)?;
        }
        _ => (),
    }
    Ok(0)
}
