use super::*;
use std::io::{BufRead, BufReader};

fn contains(v: &Value, needle: &str) -> bool {
    match v {
        Value::Array(a) => a.iter().any(|s| contains(s, needle)),
        Value::Object(m) => m.values().any(|s| contains(s, needle)),
        Value::String(s) => s.contains(needle),
        _ => false,
    }
}
pub(super) fn has(v: &Value, tag: &str) -> bool {
    v == tag || values(v).iter().any(|s| s == tag)
}
pub(super) fn overlaps(lines: impl BufRead, own: &str, start: u64, end: u64) -> bool {
    let mut skip = false;
    let mut overlap = false;
    // Drain stdout even after a match, so nft never blocks on a full pipe.
    for line in lines.lines().map_while(std::result::Result::ok) {
        if overlap {
            continue;
        }
        let mut words = line.split_ascii_whitespace();
        let Some(first) = words.next() else {
            continue;
        };
        if first == "table" {
            let (family, table) = (words.next(), words.next());
            skip = family == Some("inet") && table == Some(own);
        }
        if skip || (first != "queue" && !words.any(|v| v == "queue")) {
            continue;
        }
        for word in words.flat_map(|s| s.split([',', '{', '}', ';'])) {
            let (a, b) = word.split_once('-').unwrap_or((word, word));
            if decimal(a).is_some_and(|v| v <= end) && decimal(b).is_some_and(|v| v >= start) {
                overlap = true;
                break;
            }
        }
    }
    overlap
}
fn conflict(start: u64, end: u64) -> bool {
    let Ok(mut nft) = command("nft", &["list", "ruleset"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let bad = nft.stdout.take().is_some_and(|out| {
        overlaps(
            BufReader::new(out),
            &env_or("NFT_TABLE_NAME", "ProkopTable"),
            start,
            end,
        )
    });
    let _ = nft.wait();
    bad
}
impl Provider<'_> {
    pub(super) fn installed(&self, package: &str) -> bool {
        if self.router.installed() {
            return packages::installed(package);
        }
        silent(&mut self.router.module("core/packages", &["installed", package]))
    }
    pub(super) fn version(&self) -> String {
        let version = if self.router.installed() {
            packages::version(self.kind)
        } else {
            capture(&mut self.router.module("core/packages", &["version", self.kind]))
        }
        .unwrap_or_default();
        if !version.trim().is_empty() || !self.available() {
            return version.trim().to_owned();
        }
        let raw = output(&self.config.s("provider_bin"), &["--version"]);
        let data = if self.bye() {
            &raw
        } else {
            raw.lines()
                .next()
                .and_then(|s| s.rsplit_once("version"))
                .map_or("", |(_, v)| v)
        };
        data.split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned()
    }
    fn routes(&self) -> (bool, bool) {
        let cfg = read_json(self.config["settings"].s("config_path"));
        let inbound = env_or("SB_TPROXY_INBOUND_TAG", "tproxy-in");
        let mut outbounds = self.sections().next().is_some();
        let mut routes = outbounds;
        for (index, s) in self.sections().enumerate() {
            let tag = out_tag(&s.s(".name"));
            outbounds &= cfg.items("outbounds").iter().any(|o| {
                o["tag"] == tag
                    && if self.bye() {
                        o["type"] == "socks"
                            && o["server"] == listen()
                            && port(index).is_ok_and(|p| o.number("server_port", 0) == i64::from(p))
                    } else {
                        o["type"] == "direct"
                            && mark(self.kind, index)
                                .is_ok_and(|m| o.number("routing_mark", 0) == i64::from(m))
                    }
            });
            routes &= cfg["route"].items("rules").iter().any(|v| {
                v["action"] == "route" && has(&v["inbound"], &inbound) && has(&v["outbound"], &tag)
            });
        }
        (outbounds, routes)
    }
    pub(super) fn status(&self) -> Value {
        let kind = self.kind;
        let cfg = &self.config;
        let provider = self.available();
        let package = self.installed(kind);
        let path = cfg.s("provider_bin");
        let bin = cfg.s("binary_name");
        let mut version = if provider || package {
            self.version()
        } else {
            "not installed".to_string()
        };
        if version.is_empty() {
            version = "unknown".into();
        }
        let expected = self.sections().count();
        let configured = expected > 0;
        let running = ownership::count(&self.children);
        let supervisors = ownership::count(&self.pid);
        let restarts = fs::read_dir(&self.logs)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|v| v == "restarts"))
            .filter_map(|e| decimal(&head(e.path())))
            .fold(0u64, u64::saturating_add);
        let unstable = configured && restarts > 0;
        let standalone = self.standalone("status");
        let enabled = self.standalone("enabled");
        let (outbounds, routes) = self.routes();
        let start = cfg.number("queue_base", 0) as u64;
        let end = start
            .saturating_add(cfg.number("queue_range_size", 0) as u64)
            .saturating_sub(1);
        let overlap = !self.bye() && conflict(start, end);
        let old = cfg.s("legacy_runtime_base");
        let legacy = !old.is_empty()
            && (exists(&old)
                || contains(&cfg["sections"], &old)
                || contains(&cfg["settings"], &old));
        let conflict = running > expected || overlap || legacy || (self.bye() && standalone);
        let ready = configured
            && provider
            && !conflict
            && outbounds
            && routes
            && running == expected
            && (!self.bye() || !unstable);
        let label = if self.bye() {
            "ciadpi".to_owned()
        } else {
            format!("{kind} provider")
        };
        let message = if configured && !provider {
            format!("action={kind} is configured, but {label} is not available at {path}")
        } else if self.bye() && configured && standalone {
            "standalone byedpi service is active together with Prokop action=byedpi; port conflicts are possible".into()
        } else if self.bye() && configured && enabled {
            "standalone byedpi service autostart is enabled; disable it to avoid boot-time port conflicts with Prokop action=byedpi".into()
        } else if overlap {
            format!("external NFQUEUE rules overlap with the Prokop {kind} range {start}-{end}")
        } else if legacy {
            "legacy zapret runtime paths are still present and should be migrated".into()
        } else if running > expected || supervisors > expected {
            format!("unexpected Prokop-managed {bin} processes are running without matching action={kind} rules")
        } else if unstable && self.bye() {
            "Prokop-managed ciadpi has restarted after exiting; the ByeDPI strategy or traffic load may be unstable".into()
        } else if unstable {
            format!("Prokop-managed {bin} has restarted {restarts} times after exiting; check the strategy and the rule log in {}",self.logs.display())
        } else if configured && !ready {
            format!(
                "action={kind} is configured, but the Prokop-managed {bin} runtime is not ready"
            )
        } else if standalone && configured {
            format!("standalone {kind} is active together with Prokop action={kind}; queues are separate, but packet-level policy overlap is possible")
        } else if !provider && package {
            let what = if self.bye() {
                "ciadpi"
            } else {
                "the provider binary"
            };
            format!("{kind} package is installed, but {what} is not available at {path}")
        } else if !provider {
            let what = if self.bye() { "package" } else { "provider" };
            format!("{kind} {what} is not installed; action={kind} is unavailable")
        } else {
            format!("{kind} provider status is normal")
        };
        let mut status = json!({"installed":provider,"package_installed":package,"provider_available":provider,"provider_path":path,
            "version":version,"configured":configured,"enabled_rule_count":expected,"expected_process_count":expected,
            "running_process_count":running,"supervisor_process_count":supervisors,"restart_count":restarts,
            "runtime_unstable":unstable,"standalone_service_enabled":enabled,"standalone_service_running":standalone,
            "outbounds_configured":outbounds,"routes_configured":routes,"ready":ready,"conflict":conflict,"status_message":message});
        if self.bye() {
            status["listen_address"] = listen().into();
            status["port_base"] = number_env("BYEDPI_PORT_BASE", 1080).into();
        } else {
            status["files_available"] = exists(cfg.s("provider_files_dir")).into();
            status["ipset_available"] = exists(cfg.s("provider_ipset_dir")).into();
            status["standalone_config_present"] = cfg.on("standalone").into();
            status["standalone_conflict"] = (configured && standalone).into();
            status["luci_app_installed"] = (self.installed(&cfg.s("luci_package"))
                || exists(cfg.s("luci_menu"))
                || exists(cfg.s("luci_acl")))
            .into();
            status["queue_base"] = start.into();
            status["queue_range_end"] = end.into();
            status["queue_overlap"] = overlap.into();
            if !old.is_empty() {
                status["legacy_runtime_present"] = legacy.into();
            }
        }
        status
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queue_overlap_ignores_our_table() {
        let text="table inet mine {\n queue num 4020\n}\ntable inet other {\n queue to 4095-4098 bypass\n}";
        assert!(overlaps(text.as_bytes(), "mine", 4000, 4095));
        let inline = b"table inet other { chain x { queue num 4301 bypass } }";
        assert!(overlaps(&inline[..], "mine", 4300, 4555));
        assert!(!overlaps(&inline[..], "other", 4300, 4555));
        assert!(!overlaps(text.as_bytes(), "mine", 4000, 4094));
    }
}
