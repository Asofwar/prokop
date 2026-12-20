use super::*;

fn release_version(s: &str) -> Option<[u64; 3]> {
    let mut numbers = s.split('.');
    let major = decimal(numbers.next()?)?;
    let minor = decimal(numbers.next()?)?;
    let rest = numbers.next()?;
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    Some([major, minor, decimal(&rest[..end])?])
}
fn release_killswitch(action: &str, version: &str, apk: bool) -> bool {
    match action {
        "remove" => true,
        "upgrade" => release_version(version).map_or(apk, |v| v <= [1, 0, 31]),
        _ => false,
    }
}
fn table() -> String {
    env_or("NFT_TABLE_NAME", "ProkopTable")
}
fn present(table: &str) -> bool {
    quiet("nft", &["-t", "list", "table", "inet", table])
}
fn owns_rule(line: &str, lookup: &str, mark: u32) -> bool {
    if !line.starts_with("105:") {
        return false;
    }
    let words: Vec<_> = line.split_ascii_whitespace().collect();
    let field = |key: &str| words.windows(2).find_map(|w| (w[0] == key).then_some(w[1]));
    let Some(name) = field("lookup") else {
        return false;
    };
    name == lookup
        || name == "105"
        || field("fwmark")
            .and_then(|s| s.split_once('/'))
            .is_some_and(|(v, mask)| num(v) == Some(mark) && num(mask) == Some(mark))
}
fn interception() -> Vec<String> {
    let mut found = Vec::new();
    if present(&table()) {
        found.push(format!("nft table inet {}", table()))
    }
    let lookup = env_or("RT_TABLE_NAME", "prokop");
    let mark = num(&env_or("NFT_FAKEIP_MARK", "0x04000000")).unwrap_or(0x04000000);
    for family in ["4", "6"] {
        let rules = output(
            ip_command::read_only(),
            &[&format!("-{family}"), "rule", "show"],
        );
        if rules.lines().any(|s| owns_rule(s, &lookup, mark)) {
            found.push(format!("IPv{family} rule 105"))
        }
    }
    found
}
fn leftovers(all: bool) -> Vec<String> {
    let mut left = interception();
    let path = env_or("PROKOP_CRONTAB_FILE", "/etc/crontabs/root");
    let cron = read(&path);
    if [
        "list-update",
        "subscription-update",
        "component-update-check",
        "autotune",
        "notify",
    ]
    .iter()
    .any(|s| cron.contains(&format!("# prokop-{s}")))
    {
        left.push(format!("scheduled jobs in {path}"))
    }
    if all {
        let ks = env_or("KILLSWITCH_NFT_TABLE", "ProkopKillswitch");
        for t in [
            &ks,
            "ProkopTorrServerDirect",
            "ProkopTraffic",
            &format!("{}DpiGuard", table()),
            "ProkopConfigRestoreDpiGuard",
        ] {
            if present(t) {
                left.push(format!("nft table inet {t}"))
            }
        }
        let base = env_or("KILLSWITCH_STATE_DIR", "/etc/prokop/killswitch");
        let policy = env_or("KILLSWITCH_NFT_POLICY", &format!("{base}/policy.nft"));
        if exists(&policy) {
            left.push(format!("saved kill-switch policy {policy}"))
        }
    }
    left
}

impl Package<'_> {
    fn restore_dns(&self) {
        if yes(self.setting("dont_touch_dhcp").trim()) {
            return;
        }
        quiet(
            &env_or("PROKOP_BIN", "/usr/bin/prokop"),
            &["restore_dnsmasq"],
        );
        let dns = env_or("PROKOP_DNS_APPLY_UC", "/usr/lib/prokop/dns/apply.uc");
        if self.router.standalone() {
            self.call("dns/apply", &["failsafe-restore"]);
        } else if exists(&dns) {
            self.call(&dns, &["failsafe-restore"]);
        }
    }
    fn remove_managed(&self, keep: bool) {
        let init = env_or("PROKOP_SING_BOX_INIT", "/etc/init.d/sing-box");
        let script = read(&init);
        let marker = env_or(
            "SB_MANAGED_SERVICE_MARKER",
            "Prokop managed sing-box service for binary variants",
        );
        if !script.contains(&marker)
            && (forkop_installed()
                || !script.contains("Forkop managed sing-box service for binary variants"))
        {
            return;
        }
        if !keep {
            quiet(&init, &["stop"]);
        }
        quiet(&init, &["disable"]);
        remove_file(init);
        remove_file(env_or("PROKOP_SING_BOX_BIN", "/usr/bin/sing-box"));
        remove_file(env_or("PROKOP_SING_BOX_CRONET", "/usr/lib/libcronet.so"));
    }
    pub(super) fn prerm(&self, action: &str, version: &str) -> bool {
        let removal = action == "remove";
        if !removal
            && (quiet(&self.init, &["status"]) || self.call(INITD, &["deferred-start-pending"]))
        {
            let _ = replace(Path::new(&self.upgrade), b"1\n", 0o600);
        } else {
            remove_file(&self.upgrade)
        }
        if self.test {
            return self.strip_tables(true);
        }
        if exists(&self.watch) {
            quiet(&self.watch, &["stop"]);
        }
        let stop =
            |source: &str| silent(command(&self.init, &["stop"]).env("PROKOP_STOP_SOURCE", source));
        let stopped = stop("package");
        if removal {
            let left = leftovers(false);
            if !left.is_empty() {
                report("warn",&format!("Prokop's stop for its removal left {}; taking it down with an explicit stop",left.join(", ")));
                stop("user");
            }
            self.call(INITD, &["clear-explicit-start"]);
            for init in [&self.direct, &self.torr] {
                if exists(init) {
                    quiet(init, &["stop"]);
                }
            }
        }
        let intercepting = (removal || !stopped) && !interception().is_empty();
        let apk = action == "upgrade" && which("apk").is_some();
        if release_killswitch(action, version, apk)
            && (self.router.standalone() || exists(&self.kill))
            && !(intercepting && apk)
        {
            let reason = if removal {
                "package removal".to_owned()
            } else {
                format!(
                    "change to a release without the kill-switch ({})",
                    if version.is_empty() {
                        "unknown version"
                    } else {
                        version
                    }
                )
            };
            self.call(&self.kill, &["release", &reason]);
        }
        if intercepting && !removal {
            report("warn","Prokop did not stop and still intercepts traffic; its sing-box, DNS and routing were left in place");
            return false;
        }
        self.restore_dns();
        if removal {
            self.remove_managed(intercepting)
        }
        if intercepting {
            report("warn","Prokop could not be stopped for its removal and still intercepts traffic until a reboot; its DNS was restored")
        }
        let removed = self.strip_tables(true);
        if removal {
            let left = leftovers(true);
            if !left.is_empty() {
                report(
                    "warn",
                    &format!("Prokop's removal left in place: {}", left.join(", ")),
                );
                return false;
            }
        }
        removed
    }
}
