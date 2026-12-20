//! Optimistic edits use a private UCI session. A failed reload may revert
//! only the exact values this operation wrote, never an intervening UI edit.
use super::*;

pub(in crate::router) fn port_in_use(data: &str, listen: &str, port: &str) -> bool {
    data.lines().any(|line| {
        let mut fields = line.split_ascii_whitespace();
        let proto = fields.next().unwrap_or_default();
        if !proto.starts_with("tcp") && !proto.starts_with("udp") {
            return false;
        }
        let Some((host, p)) = fields.nth(2).and_then(|addr| addr.rsplit_once(':')) else {
            return false;
        };
        let host = host.trim_matches(['[', ']']);
        p == port && (host == listen || matches!(host, "0.0.0.0" | "::" | "*"))
    })
}
type Change<'a> = (&'a str, &'a str, &'a str);
fn commit(router: &Router, package: &str, changes: &[Change<'_>], rollback: bool) -> Result<()> {
    let path = if package == uci::package() {
        config_file()
    } else {
        format!("/etc/config/{package}")
    };
    let mut db = router.cursor()?;
    // An explicit UCI binding can provide an in-memory package without
    // a backing file. A failed file-backed open must never degrade to a
    // global commit that could publish unrelated edits in /tmp/.uci.
    let binding_only = !router.libraries.is_empty()
        && !exists(&path)
        && env::var_os("PROKOP_UCI_STATE_FILE").is_none();
    if !binding_only {
        require(db.check(json!(["open", package, path]))?)?;
    }
    for &(key, old, new) in changes {
        require(db.get(key)? == if rollback { new } else { old })?;
    }
    for &(key, old, new) in changes {
        if old == new {
            continue;
        }
        let next = if rollback { old } else { new };
        require(if next.is_empty() {
            db.delete(key)?
        } else {
            db.set(key, next)?
        })?;
    }
    require(db.check(if binding_only {
        json!(["commit", package])
    } else {
        json!(["save"])
    })?)
}

enum Reload {
    Applied,
    Stopped,
    Queued,
    Failed,
}
impl Action<'_> {
    fn setting(&mut self, msg: &str) -> Outcome {
        remove_file(runtime_file(
            "PROKOP_SYSTEM_INFO_CACHE_FILE",
            "system-info.json",
        ));
        self.report.changed = self.report.current != self.report.latest;
        self.report.current.clone_from(&self.report.latest);
        Ok(msg.into())
    }
    fn update_options(&self, changes: &[Change<'_>], rollback: bool) -> bool {
        let ok = commit(self.router, &uci::package(), changes, rollback).is_ok();
        if rollback && !ok {
            error("Settings changed or could not be restored during rollback");
        }
        ok
    }
    pub(super) fn packet_steering(&mut self) -> Outcome {
        let init = env_or("PROKOP_PACKET_STEERING_INIT", "/etc/init.d/packet_steering");
        let key = "network.@globals[0].packet_steering";
        let old = self
            .router
            .cursor()
            .and_then(|mut c| c.get(key))
            .unwrap_or_default();
        let new = if self.op == "enable" { "2" } else { "1" };
        self.report.versions(&old, new, "");
        if !exists(&init) {
            return Err("Packet Steering service is not available".into());
        }
        let changes = [(key, old.as_str(), new)];
        let failure = format!("Failed to apply Packet Steering mode {new}");
        if commit(self.router, "network", &changes, false).is_err() {
            return Err(failure);
        }
        if !quiet(&init, &["restart"]) {
            if commit(self.router, "network", &changes, true).is_ok() && old != new {
                quiet(&init, &["restart"]);
            }
            return Err(failure);
        }
        self.setting(if new == "2" {
            "Packet Steering mode 2 has been enabled"
        } else {
            "Packet Steering normal mode has been restored"
        })
    }
    fn reload(&self) -> Reload {
        let Ok(result) = command(&service_init(), &["reload", "direct-proxy"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        else {
            return Reload::Failed;
        };
        match String::from_utf8_lossy(&result.stdout).trim() {
            "stopped" => Reload::Stopped,
            _ if !result.status.success() && service::after_stop().is_none() => Reload::Stopped,
            _ if !result.status.success() => Reload::Failed,
            "queued" => Reload::Queued,
            _ => Reload::Applied,
        }
    }
    pub(super) fn direct_proxy(&mut self) -> Outcome {
        let prefix = format!("{}.settings.direct_proxy_", uci::package());
        let (enabled, port) = (format!("{prefix}enabled"), format!("{prefix}port"));
        let settings = self
            .router
            .settings()
            .map_err(|_| "Failed to read Direct Proxy settings")?;
        let old = settings.s("direct_proxy_enabled");
        let old_port = settings.s("direct_proxy_port");
        let target = bit(self.op == "enable");
        let new_port = if decimal(old_port.trim()).is_some_and(|n| (1..=65535).contains(&n)) {
            old_port.trim()
        } else {
            "2080"
        };
        self.report.versions(bit(old == "1"), target, "");
        if !exists(service_init()) {
            return Err("Prokop service is not available".into());
        }
        if old != "1" && target == "1" {
            let addr = self.out(RUNTIME, &["service-listen-address"]);
            if addr.is_empty() {
                return Err("Failed to determine the Direct Proxy LAN address".into());
            }
            let sockets = output("netstat", &["-ln"]);
            if sockets.is_empty() {
                return Err(format!(
                    "Failed to verify whether Direct Proxy port {new_port} is available"
                ));
            }
            if port_in_use(&sockets, &addr, new_port) {
                return Err(format!("Direct Proxy port {new_port} is already in use"));
            }
        }
        let changes = [
            (enabled.as_str(), old.as_str(), target),
            (port.as_str(), old_port.as_str(), new_port),
        ];
        if !self.update_options(&changes, false) {
            return Err("Failed to save Direct Proxy settings".into());
        }
        if self.ok(STATE, &["stop-requested"])
            || (!self.running
                && !self.ok(
                    STATE,
                    &["runtime-apply-allowed", &self.constants.s("NFT_TABLE_NAME")],
                ))
        {
            info("Prokop is not running; the Direct Proxy setting applies at its next start");
        } else {
            match self.reload(){
                Reload::Applied=>(),
                Reload::Stopped=>info("Prokop was stopped by the user during its reload; the Direct Proxy setting applies at its next start"),
                Reload::Queued=>info("Another Prokop operation is running; the Direct Proxy setting applies with the reload queued behind it"),
                Reload::Failed=>{
                    let rolled_back=self.update_options(&changes,true);
                    if self.ok(STATE,&["sing-box-process-conflict"]){
                        return Err("Failed to apply Direct Proxy settings: another sing-box process makes the ownership of the Prokop runtime ambiguous; Prokop runs on with the previous Direct Proxy settings".into());
                    }
                    if rolled_back && matches!(self.reload(),Reload::Failed) && service::after_stop().is_some(){
                        error("Prokop did not reload with the previous Direct Proxy settings");
                    }
                    return Err("Failed to apply Direct Proxy settings".into());
                }
            }
        }
        self.setting(if target == "1" {
            "Direct Proxy has been enabled"
        } else {
            "Direct Proxy has been disabled"
        })
    }
    pub(super) fn torr_direct(&mut self) -> Outcome {
        let key = format!("{}.settings.torrserver_direct_enabled", uci::package());
        let old = self
            .router
            .settings()
            .map_err(|_| "Failed to read TorrServer Direct settings")?
            .s("torrserver_direct_enabled");
        let target = bit(self.op == "enable");
        self.report.versions(bit(old == "1"), target, "");
        let init = env_or(
            "PROKOP_TORRSERVER_DIRECT_INIT",
            "/etc/init.d/prokop-torrserver-direct",
        );
        if !exists(&init) || !self.has(DIRECT) {
            return Err("TorrServer Direct service is not available".into());
        }
        if target == "1" {
            if !quiet("modprobe", &["nft_socket"])
                && (!self.logged(
                    "Installing TorrServer Direct kernel support",
                    &mut self.add("kmod-nft-socket"),
                ) || !quiet("modprobe", &["nft_socket"]))
            {
                return Err(
                    "This firmware does not provide kmod-nft-socket required for TorrServer Direct"
                        .into(),
                );
            }
            let status: Value =
                serde_json::from_str(&self.out(DIRECT, &["status"])).unwrap_or_default();
            if !status.on("running") {
                return Err("TorrServer is not running".into());
            }
            if !status.on("available") {
                return Err("TorrServer does not have a dedicated cgroup".into());
            }
        }
        let changes = [(key.as_str(), old.as_str(), target)];
        if !self.update_options(&changes, false) {
            return Err("Failed to save TorrServer Direct settings".into());
        }
        let apply = |enable| {
            if enable {
                quiet(&init, &["enable"])
                    && quiet(&init, &["restart"])
                    && self.ok(DIRECT, &["reconcile"])
            } else {
                quiet(&init, &["stop"]) && quiet(&init, &["disable"])
            }
        };
        if !apply(target == "1") {
            if self.update_options(&changes, true) && old != target {
                apply(old == "1");
            }
            return Err("Failed to apply TorrServer Direct settings".into());
        }
        self.setting(if target == "1" {
            "TorrServer Direct has been enabled"
        } else {
            "TorrServer Direct has been disabled"
        })
    }
}
