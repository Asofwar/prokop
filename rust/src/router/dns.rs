//! Own dnsmasq setup, backup, conditional forwarders, restoration and
//! kill-switch attachment. Only a successful commit triggers a restart.
use super::*;
use uci::Cursor;

const ROOT: &str = "dhcp.@dnsmasq[0]";
const KEYS: [&str; 4] = ["server", "noresolv", "cachesize", "notinterface"];
fn key(name: &str) -> String {
    format!("{ROOT}.{name}")
}
fn backup(name: &str) -> String {
    format!("{ROOT}.prokop_{name}")
}
fn previous(name: &str) -> String {
    format!("{ROOT}.forkop_{name}")
}
fn contains(s: &str, item: &str) -> bool {
    s.split_ascii_whitespace().any(|x| x == item)
}

struct Dns {
    db: Cursor,
    file: String,
    address: String,
    legacy: String,
    servers: String,
    blocked: String,
    edit: bool,
}
impl Dns {
    fn new(router: &Router) -> Result<Self> {
        let dir = env_or("KILLSWITCH_STATE_DIR", "/etc/prokop/killswitch");
        Ok(Self {
            db: router.cursor()?,
            file: env_or("PROKOP_DNSMASQ_CONFIG_FILE", "/etc/config/dhcp"),
            address: dns_address(),
            legacy: env_or("PROKOP_LEGACY_FORKOP_ROOT", ""),
            servers: format!("{dir}/dnsmasq.servers"),
            blocked: format!("{dir}/dns-blocked.servers"),
            edit: false,
        })
    }
    fn owned(&self, s: &str) -> bool {
        s.strip_prefix(&self.address)
            .is_some_and(|tail| tail.is_empty() || tail.starts_with('#'))
    }
    fn retained(&self, s: &str) -> Vec<String> {
        s.split_ascii_whitespace()
            .filter(|v| !self.owned(v))
            .map(str::to_owned)
            .collect()
    }
    fn legacy_init(&self) -> String {
        format!("{}/etc/init.d/forkop", self.legacy)
    }
    fn legacy_installed(&self) -> bool {
        Path::new(&self.legacy_init()).exists()
    }
    fn legacy_active(&self) -> bool {
        self.legacy_installed()
            && (output("nft", &["list", "tables"])
                .lines()
                .any(|line| line.trim() == "table inet ForkopTable")
                || execute(
                    command(&self.legacy_init(), &["status"])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null()),
                ) == 0)
    }
    fn legacy_servers(&self) -> String {
        format!("{}/etc/forkop/killswitch/dnsmasq.servers", self.legacy)
    }
    fn legacy_instances(&mut self) -> Result<bool> {
        Ok(self.db.exists("dhcp.prokop")? || self.db.exists("dhcp.forkop")?)
    }
    fn settings(&mut self, field: &str) -> Result<String> {
        self.db.get(&format!("{}.settings.{field}", uci::package()))
    }
    fn disabled(&mut self) -> Result<bool> {
        Ok(yes(&self.settings("dont_touch_dhcp")?))
    }
    fn default_servers(&mut self) -> Result<String> {
        self.db.get(&key("server"))
    }
    fn forwarded(&mut self) -> Result<bool> {
        Ok(self
            .default_servers()?
            .split_ascii_whitespace()
            .any(|v| self.owned(v)))
    }
    fn present(&mut self) -> Result<bool> {
        Ok(self.forwarded()? || self.legacy_instances()?)
    }
    fn managed(&mut self) -> Result<bool> {
        for k in ["server", "noresolv", "cachesize", "unset", "notinterface"] {
            if !self.db.get(&backup(k))?.is_empty() {
                return Ok(true);
            }
        }
        if self.legacy_instances()? {
            return Ok(true);
        }
        if !self.legacy_installed() {
            for k in KEYS {
                if !self.db.get(&previous(k))?.is_empty() {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
    fn adopt(&mut self) -> Result<bool> {
        if self.legacy_installed() {
            return Ok(false);
        }
        let mut adopted = false;
        for k in KEYS {
            let prev = previous(k);
            let value = self.db.get(&prev)?;
            if value.is_empty() {
                continue;
            }
            let own = backup(k);
            if self.db.get(&own)?.is_empty() {
                if matches!(k, "server" | "notinterface") {
                    for item in value.split_ascii_whitespace() {
                        if k != "server" || !self.owned(item) {
                            self.db.add_list(&own, item)?;
                        }
                    }
                } else {
                    self.db.set(&own, value)?;
                }
            }
            self.db.delete(&prev)?;
            adopted = true;
        }
        Ok(adopted)
    }
    fn complete(&mut self) -> Result<bool> {
        let servers = self.default_servers()?;
        if !servers.split_ascii_whitespace().any(|v| self.owned(v)) {
            return Ok(false);
        }
        let saved = self.db.get(&backup("server"))?;
        if saved
            .split_ascii_whitespace()
            .any(|v| v.starts_with('/') && !contains(&servers, v))
        {
            return Ok(false);
        }
        Ok(self.db.get(&key("noresolv"))? == "1"
            && self.db.get(&key("cachesize"))? == "0"
            && !self.legacy_instances()?)
    }

    fn save(&mut self, restart: bool) -> Result<bool> {
        if !self.db.check(json!(["save"]))? {
            if self.db.check(json!(["conflict"]))? {
                log(
                    "info",
                    &format!(
                        "The dnsmasq settings in {} changed while Prokop edited them",
                        self.file
                    ),
                );
            } else {
                log(
                    "error",
                    &format!("Could not save the dnsmasq settings in {}", self.file),
                );
            }
            return Ok(false);
        }
        Ok(!restart || run(&env_or("DNSMASQ_INIT", "/etc/init.d/dnsmasq"), &["restart"]))
    }
    fn status(&mut self) -> Result<bool> {
        let current = if self.db.check(json!(["available"]))? {
            self.db.get(&key("serversfile"))?
        } else {
            String::new()
        };
        let attached = current == self.servers;
        let legacy = current == self.legacy_servers();
        let result = json!({"armed":Path::new(&self.blocked).exists(),"managed":!self.disabled()?,
            "serversfile":current,"attached":attached,"conflict":!current.is_empty()&&!attached&&!legacy,
            "legacy_attached":legacy,"prokop_dns":self.present()?,"blocking":attached&&!read(&self.servers).is_empty()});
        println!("{}", json_text(&result));
        Ok(true)
    }

    fn switch(&mut self, blocking: bool, release: bool) -> Result<bool> {
        let armed = Path::new(&self.blocked).exists() && !self.disabled()?;
        let path = Path::new(&self.servers);
        let option = key("serversfile");
        let current = self.db.get(&option)?;
        let legacy = release && current == self.legacy_servers();
        if !armed {
            if !path.exists() && !legacy {
                return Ok(false);
            }
            let attached = current == self.servers || legacy;
            if attached {
                self.db.delete(&option)?;
            }
            let _ = fs::remove_file(path);
            return Ok(attached);
        }
        if !self.db.exists(ROOT)? {
            log(
                "warn",
                &format!(
                    "Kill-switch DNS protection is unavailable: there is no dnsmasq section in {}",
                    self.file
                ),
            );
            return Ok(false);
        }
        if !current.is_empty() && current != self.servers && !legacy {
            log("warn",&format!("Kill-switch DNS protection is unavailable: dnsmasq already uses servers file {current}"));
            return Ok(false);
        }
        let content = if blocking {
            read(&self.blocked)
        } else {
            String::new()
        };
        let changed = !path.exists() || read(path) != content;
        if changed && flush_as(path, content.as_bytes(), 0o644, true).is_err() {
            log(
                "error",
                "Could not write the kill-switch dnsmasq servers file",
            );
            return Ok(false);
        }
        if current != self.servers {
            self.db.set(&option, self.servers.as_str())?;
        }
        Ok(changed || current != self.servers)
    }

    fn cleanup(&mut self) -> Result<()> {
        let legacy = self.legacy_instances()?;
        let mut names = String::new();
        if legacy {
            for path in ["dhcp.prokop.interface", "dhcp.forkop.interface"] {
                names = self.db.get(path)?;
                if !names.is_empty() {
                    break;
                }
            }
            if names.is_empty() {
                names = self.settings("source_network_interfaces")?;
            }
            if names.is_empty() {
                names = "br-lan".into();
            }
        }
        self.db.delete("dhcp.prokop")?;
        self.db.delete("dhcp.forkop")?;
        let backup = backup("notinterface");
        let dest = key("notinterface");
        let saved = self.db.get(&backup)?;
        if !saved.is_empty() {
            self.db.delete(&dest)?;
            for v in saved.split_ascii_whitespace() {
                self.db.add_list(&dest, v)?;
            }
        } else if legacy {
            for v in names.split_ascii_whitespace() {
                self.db.del_list(&dest, v)?;
            }
        }
        self.db.delete(&backup)?;
        Ok(())
    }

    fn configure(&mut self) -> Result<()> {
        let active = self.default_servers()?;
        let source = backup("server");
        let mut saved = self.db.get(&source)?;
        if self.retained(&saved).is_empty() {
            if !saved.is_empty() {
                self.db.delete(&source)?;
            }
            self.db.set(&source, json!(self.retained(&active)))?;
            saved = self.db.get(&source)?;
        }
        let unset = backup("unset");
        if !active.split_ascii_whitespace().any(|v| self.owned(v)) {
            for field in ["noresolv", "cachesize"] {
                let name = backup(field);
                if !self.db.get(&name)?.is_empty() || contains(&self.db.get(&unset)?, field) {
                    continue;
                }
                let current = self.db.get(&key(field))?;
                if current.is_empty() {
                    self.db.add_list(&unset, field)?;
                } else {
                    self.db.set(&name, current)?;
                }
            }
        }
        let mut servers = vec![self.address.as_str()];
        servers.extend(
            saved
                .split_ascii_whitespace()
                .filter(|s| s.starts_with('/')),
        );
        for entry in active
            .split_ascii_whitespace()
            .filter(|s| s.starts_with('/'))
        {
            if !servers.contains(&entry) {
                servers.push(entry);
            }
        }
        self.db.set(&key("server"), json!(servers))?;
        self.db.set(&key("noresolv"), "1")?;
        self.db.set(&key("cachesize"), "0")?;
        Ok(())
    }
    fn restore(&mut self) -> Result<()> {
        let active = self.default_servers()?;
        let source = backup("server");
        let saved = self.db.get(&source)?;
        let mut servers = self.retained(&saved);
        if servers.is_empty() {
            servers = self.retained(&active);
        }
        self.db.set(&key("server"), json!(servers))?;
        self.db.delete(&source)?;
        let unset = backup("unset");
        let managed = active.split_ascii_whitespace().any(|v| self.owned(v));
        for (field, fallback) in [("noresolv", "0"), ("cachesize", "150")] {
            let name = backup(field);
            let current = self.db.get(&name)?;
            if !current.is_empty() {
                self.db.set(&key(field), current)?;
            } else if contains(&self.db.get(&unset)?, field) {
                self.db.delete(&key(field))?;
            } else if managed {
                self.db.set(&key(field), fallback)?;
            }
            self.db.delete(&name)?;
        }
        self.db.delete(&unset)?;
        Ok(())
    }

    fn operation(&mut self, mode: &str, option: &str) -> Result<bool> {
        match mode {
            "has-prokop-dns"=>return self.present(),
            "has-managed-state"=>return self.managed(),
            "default-config-complete"=>return self.complete(),
            "killswitch-status"=>return self.status(),
            "configure"|"restore"|"failsafe-restore"|"killswitch-refresh"=>(),
            _=>return Err(Failure(1,"Usage: dns/apply.uc <configure|restore|failsafe-restore|has-prokop-dns|has-managed-state|default-config-complete|killswitch-refresh [release-legacy]|killswitch-status>".into()))
        }
        if !self.db.check(json!(["available"]))? && !Path::new(&self.file).exists() {
            return Ok(true);
        }
        let configure = mode == "configure";
        let failsafe = mode == "failsafe-restore";
        let refresh = mode == "killswitch-refresh";
        if !configure && !refresh && self.legacy_active() {
            log(
                "warn",
                if failsafe {
                    "DNS rollback skipped: dnsmasq belongs to the running Forkop"
                } else {
                    "dnsmasq is not restored: it belongs to the running Forkop"
                },
            );
            return Ok(true);
        }
        self.edit = self.db.check(json!([
            "open",
            "dhcp",
            self.file,
            env_or("PROKOP_UCI_CLI", "uci")
        ]))?;
        if !self.edit {
            if !configure && !Path::new(&self.file).exists() {
                return Ok(true);
            }
            log(
                "error",
                &format!("Could not read the dnsmasq settings in {}", self.file),
            );
            return Ok(false);
        }
        if refresh {
            if self.legacy_active() {
                log(
                    "warn",
                    "Kill-switch DNS refresh skipped: dnsmasq belongs to the running Forkop",
                );
                return Ok(true);
            }
            let blocking = !self.present()?;
            if !self.switch(blocking, option == "release-legacy")? {
                return Ok(true);
            }
            return self.save(true);
        }
        if configure {
            if !self.db.exists(ROOT)? {
                log(
                    "warn",
                    &format!(
                        "There is no dnsmasq section in {}: DNS is not forwarded to sing-box",
                        self.file
                    ),
                );
                return Ok(true);
            }
            if self.legacy_active() {
                log(
                    "error",
                    "dnsmasq is not configured: it belongs to the running Forkop",
                );
                return Ok(false);
            }
        } else if failsafe {
            if self.disabled()? {
                if !self.managed()? {
                    log("info","DNS rollback skipped: dont_touch_dhcp is enabled and no Prokop dnsmasq changes were found");
                    return Ok(true);
                }
                log("warn","Rolling back previous Prokop dnsmasq changes because dont_touch_dhcp is enabled");
            } else {
                log("warn", "Rolling back Prokop DNS changes in dnsmasq");
            }
        } else {
            log("info", "Restoring DNS settings in dnsmasq");
        }

        let adopted = self.adopt()?;
        let shutdown = read(state_dir().join("shutdown_correctly"));
        let force =
            failsafe || option == "force" || shutdown.trim() == if configure { "1" } else { "0" };
        if !force {
            let done = if configure {
                self.complete()?
            } else {
                !self.present()?
            };
            if done {
                log(
                    "info",
                    if configure {
                        "dnsmasq already points to sing-box"
                    } else {
                        "dnsmasq already uses non-Prokop DNS settings; restore is not required"
                    },
                );
                if self.switch(!configure, false)? {
                    return self.save(true);
                }
                return if adopted { self.save(false) } else { Ok(true) };
            }
            if !configure {
                log(
                    "info",
                    "Prokop DNS settings are still present; restoring DNS settings in dnsmasq",
                );
            }
        }
        if configure {
            log("info", "Configuring dnsmasq to forward DNS to sing-box");
        }
        self.cleanup()?;
        if configure {
            self.configure()?;
        } else {
            self.restore()?;
        }
        let changed = self.switch(!configure, false)?;
        let restart = !failsafe || changed || self.db.check(json!(["changed"]))?;
        self.save(restart)
    }
}

pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    // A concurrent DHCP edit invalidates the whole snapshot. Open a fresh
    // cursor and derive the new patch from the administrator's commit.
    for attempt in 1..=5 {
        let mut dns = Dns::new(router)?;
        let ok = dns.operation(arg(args, 0), arg(args, 1))?;
        if !dns.edit || !dns.db.check(json!(["conflict"]))? {
            return Ok(u8::from(!ok));
        }
        if attempt == 5 {
            log("error",&format!("Could not save the dnsmasq settings in {}: the file kept changing while Prokop edited it",dns.file));
        }
    }
    Ok(1)
}
