//! The watcher is owned by procd. Keep the UCI binding alive across package
//! removal so the orphan cleanup can still detach dnsmasq's servers file.
use super::*;
use crate::router::network::Network;
use std::{cmp::Reverse, os::unix::fs::MetadataExt, thread};

pub(super) fn standby(listed: &str) -> bool {
    listed.contains(&format!("redirect to :{}", standby_port()))
}
pub(super) fn tag(listed: &str) -> &str {
    listed
        .split("comment \"")
        .skip(1)
        .filter_map(|s| s.split_once('"').map(|v| v.0))
        .find(|s| {
            s.strip_prefix("prokop-exempt-").is_some_and(|v| {
                !v.is_empty()
                    && v.bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            })
        })
        .unwrap_or_default()
}
pub(super) fn clear_dns() {
    for proto in ["udp", "tcp"] {
        quiet("conntrack", &["-D", "-p", proto, "--dport", "53"]);
    }
}
pub(super) struct Redirect {
    rules: Vec<String>,
    tag: String,
}
fn build(data: &Value, usable: &[usize]) -> Option<Redirect> {
    let mut entries = vec![];
    for &i in usable {
        for source in data["groups"][i].items("sources") {
            if let Some(cidr) = source.as_str().and_then(Network::parse) {
                entries.push((cidr, exempt_port(i)));
            }
        }
    }
    if entries.is_empty() {
        return None;
    }
    entries.sort_by(|(a, _), (b, _)| {
        (a.six, Reverse(a.prefix), &a.text).cmp(&(b.six, Reverse(b.prefix), &b.text))
    });
    let mut rules = vec![];
    for (net, port) in entries {
        let (family, skip, local, more) = if net.six {
            (
                "ip6",
                "dns_intercept_skip6",
                "localv6",
                " ip6 daddr != @dns_intercept_lan6",
            )
        } else {
            ("ip", "dns_intercept_skip4", "localv4", "")
        };
        let from = format!("iifname @ks_interfaces {family} saddr {}", net.text);
        for proto in ["udp", "tcp"] {
            rules.push(format!(
                "{from} fib daddr type local {proto} dport 53 counter redirect to :{port}"
            ));
        }
        if data["intercept"] == true {
            let foreign=format!("{from} {family} saddr != @{skip} {family} daddr != @{local} {family} daddr != @{skip}{more}");
            for proto in ["udp", "tcp"] {
                rules.push(format!("{foreign} fib daddr type != local {proto} dport 53 counter redirect to :{port}"));
            }
        }
    }
    let hash = rules.join("\n").bytes().fold(0x811c9dc5u32, |h, c| {
        (h ^ u32::from(c)).wrapping_mul(0x01000193)
    });
    Some(Redirect {
        rules,
        tag: format!("prokop-exempt-{hash:08x}"),
    })
}

#[derive(Default, Clone, Copy)]
struct Probe {
    failures: u64,
    skipped: u64,
    seen: bool,
}
impl Probe {
    fn usable(&mut self, i: usize, sig: &str) -> bool {
        if self.seen && self.failures == 0 {
            self.skipped += 1;
            if self.skipped < interval("EXEMPT_PROBE_PASSES", 5) {
                return true;
            }
        }
        let answer = output(
            "dig",
            &[
                "+short",
                "+time=1",
                "+tries=1",
                "-p",
                &exempt_port(i).to_string(),
                "@127.0.0.1",
                &probe_name(i, sig),
                "A",
            ],
        );
        self.failures = if answer.trim() == "127.0.0.1" {
            0
        } else if self.seen {
            self.failures + 1
        } else {
            2
        };
        self.seen = true;
        self.skipped = 0;
        self.failures < 2
    }
}

type Stamp = (u64, i64, i64, u64);
fn stamp(path: &Path) -> Option<Stamp> {
    fs::metadata(path)
        .ok()
        .map(|m| (m.ino(), m.mtime(), m.mtime_nsec(), m.len()))
}
#[derive(Default)]
struct RedirectCache {
    stamps: Option<(Stamp, Stamp)>,
    data: Option<Value>,
    probes: [Probe; MAX_GROUPS],
    usable: Vec<usize>,
    redirect: Option<Redirect>,
}
impl RedirectCache {
    fn active(
        &mut self,
        ks: &Switch<'_>,
        db: &mut uci::Cursor,
        forwarding: bool,
    ) -> Option<&Redirect> {
        if forwarding
            || resolver::option(db, "serversfile") != ks.servers.to_string_lossy()
            || !fs::metadata(&ks.servers).is_ok_and(|f| f.len() > 0)
        {
            *self = Self::default();
            return None;
        }
        let stamps = stamp(&ks.exempt).zip(stamp(&ks.state));
        if self.stamps != stamps {
            *self = Self {
                stamps,
                data: stamps.and_then(|_| ks.valid_exempt()),
                ..Self::default()
            };
        }
        let data = self.data.as_ref()?;
        let sig = data["sig"].as_str()?;
        let usable = (0..data.items("groups").len().min(MAX_GROUPS))
            .filter(|&i| self.probes[i].usable(i, sig))
            .collect::<Vec<_>>();
        if self.usable != usable {
            self.redirect = build(data, &usable);
            self.usable = usable;
        }
        self.redirect.as_ref()
    }
}

#[derive(Default)]
struct Health {
    standby: bool,
    failures: u32,
    successes: u32,
}
impl Health {
    fn probe(&mut self, ks: &Switch<'_>, forwarding: bool) -> bool {
        if !forwarding || !ks.blocked.exists() {
            *self = Self::default();
            return true;
        }
        if !self.standby && lock::busy(&ks.reload) {
            self.failures = 0;
            return false;
        }
        if quiet(
            "dig",
            &[
                "+time=1",
                "+tries=1",
                &format!("@{}", dns_address()),
                &env_or("FAKEIP_TEST_DOMAIN", "fakeip.podkop.fyi"),
                "A",
            ],
        ) {
            self.successes = self.successes.saturating_add(1);
            self.failures = 0;
            if self.standby && self.successes >= 2 {
                self.standby = false;
                ks_log(
                    "info",
                    "sing-box answers DNS again; client DNS goes through Prokop",
                );
            }
            return !self.standby;
        }
        self.failures = self.failures.saturating_add(1);
        self.successes = 0;
        if !self.standby && self.failures >= 3 {
            self.standby = true;
            ks_log("warn","sing-box does not answer DNS; protected names are blocked and other names use the standby resolver");
        }
        false
    }
}

impl Switch<'_> {
    pub(super) fn chain(&self) -> Option<String> {
        capture(&mut command(
            "nft",
            &["list", "chain", "inet", &self.table, "ks_dns"],
        ))
    }
    pub(super) fn redirect(&self, standby: bool, exempt: Option<&Redirect>) -> bool {
        let chain = format!("inet {} ks_dns", self.table);
        let mut rules = format!("flush chain {chain}\n");
        if standby {
            for proto in ["udp", "tcp"] {
                rules.push_str(&format!("add rule {chain} iifname @ks_interfaces {proto} dport 53 counter redirect to :{}\n",standby_port()));
            }
        } else if let Some(redirect) = exempt {
            for rule in &redirect.rules {
                rules.push_str(&format!(
                    "add rule {chain} {rule} comment \"{}\"\n",
                    redirect.tag
                ));
            }
        }
        let Ok(tmp) = Temp::new() else {
            return false;
        };
        if checked_file(&tmp.0, &rules).is_err()
            || read(&tmp.0) != rules
            || !quiet("nft", &["-f", &tmp.0])
        {
            return false;
        }
        clear_dns();
        true
    }
    fn update_chain(&self, listed: &str, want: bool, exempt: Option<&Redirect>) {
        let desired = exempt.map_or("", |e| &e.tag);
        let current = tag(listed);
        if standby(listed) == want && current == desired {
            return;
        }
        if !self.redirect(want, exempt) {
            let target = if want {
                "standby resolver"
            } else if !desired.is_empty() {
                "resolvers of excluded devices"
            } else {
                "Prokop resolver"
            };
            ks_log(
                "error",
                &format!("could not switch client DNS to the {target}"),
            );
        } else if current != desired {
            ks_log(
                "info",
                if desired.is_empty() {
                    "excluded devices resolve through the shared DNS block list"
                } else {
                    "excluded devices of sections that exempt them resolve their names through their own resolvers while Prokop is stopped"
                },
            );
        }
    }
    fn detach(&self, db: &mut uci::Cursor) -> Result<bool> {
        let key = "dhcp.@dnsmasq[0].serversfile";
        let file = env_or("PROKOP_DNSMASQ_CONFIG_FILE", "/etc/config/dhcp");
        for _ in 0..5 {
            require(db.open("dhcp", &file))?;
            if db.get(key)? != self.servers.to_string_lossy() {
                return Ok(false);
            }
            if db.delete(key)? && db.save() {
                return Ok(true);
            }
            require(db.conflict)?;
        }
        Err(failed())
    }
    fn orphaned(&self, db: &mut uci::Cursor) {
        ks_log("warn","the Prokop package is gone and nothing lifted the kill-switch; removing its protection");
        drop_table(&self.table);
        let detached = self.detach(db);
        for path in [
            &self.blocked,
            &self.standby,
            &self.exempt,
            &self.policy,
            &self.include,
        ] {
            remove_file(path);
        }
        if detached.is_ok() {
            remove_file(&self.servers);
        } else {
            let note = if checked_file(&self.servers, "").is_ok() {
                "; it was emptied instead"
            } else {
                " or empty it"
            };
            ks_log("error",&format!("could not detach the block list {} from dnsmasq{note}. Remove option serversfile from dhcp.@dnsmasq[0]",self.servers.display()));
        }
        resolver::prune(&cache_dir(), &HashSet::new());
        if !matches!(detached, Ok(false)) {
            quiet(&env_or("DNSMASQ_INIT", "/etc/init.d/dnsmasq"), &["restart"]);
        }
        quiet(
            "ubus",
            &[
                "call",
                "service",
                "delete",
                &json_text(&json!({"name":"prokop-killswitch"})),
            ],
        );
    }
    pub(super) fn watch(&self) -> Result<()> {
        let mut db = self.router.cursor()?;
        db.refresh("dhcp");
        let owner = if self.router.standalone() {
            // The mandatory companion can outlive an uninstall. Only the
            // CLI belongs to the package whose policy the watcher protects.
            PathBuf::from(prokop_bin())
        } else {
            self.router.lib.join("killswitch/runtime.uc")
        };
        let mut health = Health {
            standby: self.chain().is_some_and(|s| standby(&s)),
            ..Health::default()
        };
        let mut redirects = RedirectCache::default();
        let mut missing = 0;
        let count = interval("WATCH_ITERATIONS", 0);
        let step = interval("WATCH_INTERVAL_MS", 2000);
        let quiet = interval("WATCH_QUIET_INTERVAL_MS", step.saturating_mul(5) / 2);
        let pid = std::process::id().to_string();
        let parent = process::stat_field(&pid, 1);
        for _ in 0..if count == 0 { u64::MAX } else { count } {
            if process::stat_field(&pid, 1) != parent {
                break;
            }
            if !exists(&owner) {
                missing += 1;
                if missing >= 5 {
                    self.orphaned(&mut db);
                    break;
                }
                thread::sleep(Duration::from_millis(step));
                continue;
            }
            missing = 0;
            if !self.saved() {
                health.standby = false;
                thread::sleep(Duration::from_millis(quiet));
                continue;
            }
            db.refresh("dhcp");
            let forwarding = resolver::forwarding(&mut db);
            let mut idle = health.probe(self, forwarding);
            if let Some(listed) = self.chain() {
                let exempt = if health.standby {
                    None
                } else {
                    redirects.active(self, &mut db, forwarding)
                };
                if exempt.is_some() {
                    idle = false;
                }
                self.update_chain(&listed, health.standby, exempt);
            }
            thread::sleep(Duration::from_millis(if idle { quiet } else { step }));
        }
        Ok(())
    }
}
