//! The retired Forkop VPN guard saved the previous flow-offload flags.
//! Never discard these settings if the UCI transaction failed.
use super::*;
const INCLUDE: &str = "firewall.forkop_vpn_guard";
const TABLE: &str = "ForkopVpnGuard";
impl Package<'_> {
    pub(super) fn remove_legacy_guard(&self) -> Result<bool> {
        let root = env_or("PROKOP_LEGACY_GUARD_ROOT", "");
        let state = format!("{root}/etc/forkop/vpn-guard");
        let runtime = format!("{root}/tmp/forkop-vpn-guard");
        let script = format!("{root}/etc/init.d/forkop-guard");
        let table = quiet("nft", &["list", "table", "inet", TABLE]);
        let mut cursor = self.router.cursor()?;
        let include = cursor.exists(INCLUDE)?;
        if !table && !include && !exists(&state) && !exists(&runtime) && !exists(&script) {
            return Ok(true);
        }
        let policy = read_json(format!("{state}/policy.json"));
        let saved = &policy["saved_offload"];
        quiet(
            "ubus",
            &[
                "call",
                "service",
                "delete",
                &json_text(&json!({"name":"forkop-guard"})),
            ],
        );
        for entry in fs::read_dir(format!("{root}/etc/rc.d"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = entry.file_name();
            if name
                .to_str()
                .and_then(|s| s.strip_prefix(['S', 'K']))
                .and_then(|s| s.strip_suffix("forkop-guard"))
                .and_then(decimal)
                .is_some()
            {
                remove_file(entry.path())
            }
        }
        if table {
            quiet("nft", &["flush", "chain", "inet", TABLE, "dns"]);
        }
        for protocol in ["udp", "tcp"] {
            quiet("conntrack", &["-D", "-p", protocol, "--dport", "53"]);
        }
        let mut changed = false;
        let mut ok = true;
        for key in ["flow_offloading", "flow_offloading_hw"] {
            let old = if saved[key].is_null() && include {
                cursor.get(&format!("{INCLUDE}.saved_{key}"))?
            } else {
                saved.s(key)
            };
            let path = format!("firewall.@defaults[0].{key}");
            if old == "1" && cursor.get(&path)? != "1" {
                ok &= cursor.set(&path, "1")?;
                changed = true;
            }
        }
        if include {
            ok &= cursor.delete(INCLUDE)?;
            changed = true
        }
        if changed {
            ok = ok && cursor.check(json!(["commit", "firewall"]))?;
            if !ok {
                report("warn","Could not save the firewall settings the retired VPN guard changed (flow offload, its include); the next package install tries again")
            } else if executable("/etc/init.d/firewall") {
                quiet("/etc/init.d/firewall", &["reload"]);
            }
        }
        if ok {
            remove_tree(state);
        }
        remove_tree(runtime);
        remove_file(script);
        for path in [
            "/etc/hotplug.d/iface/95-forkop-guard",
            "/lib/upgrade/keep.d/forkop-guard",
            "/usr/share/forkop/vpn-guard-firewall.sh",
        ] {
            remove_file(format!("{root}{path}"))
        }
        Ok(ok)
    }
}
