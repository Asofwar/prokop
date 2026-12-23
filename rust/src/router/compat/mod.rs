//! Names and ownership checks for upgraded routers. Legacy paths are
//! read during import/restore and are never defaults for a new installation.
use super::*;
pub(super) mod mirrors;
pub(super) const NAME: &str = "forkop";
pub(super) const SERVICES: [&str; 3] = [NAME, "forkop-killswitch", "forkop-torrserver-direct"];
pub(super) const PACKAGES: [&str; 3] = ["luci-i18n-forkop-ru", "luci-app-forkop", NAME];
pub(super) const CLI: &str = "usr/bin/forkop";
pub(super) const LAUNCHER: &str = "# Forkop X Zapret-Manager launcher";
// Import may clean these after the old services stop. The two guards
// have a separate handover and are only unconditionally removed on uninstall.
pub(super) const RUNTIME_TABLES: [&str; 7] = [
    TABLE,
    "ForkopTableDpiGuard",
    "ForkopConfigRestore",
    "ForkopConfigRestoreDpiGuard",
    "ForkopAutotuneProbe",
    "ForkopAutotuneVerify",
    "ForkopTorrServerDirect",
];
pub(super) fn runtime_name(name: &str) -> bool {
    name.strip_prefix(NAME)
        .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with(['-', '.']))
}
pub(super) const INIT: &str = "/etc/init.d/forkop";
pub(super) const TABLE: &str = "ForkopTable";
pub(super) const SERVICE_MARKER: &str = "Forkop managed sing-box service for binary variants";
pub(super) const DNS_INSTANCE: &str = "dhcp.forkop";
pub(super) const SNAPSHOT_VERSION: &str = "forkop_version";
pub(super) const ZAPRET_RUNTIME: &str = "/var/run/forkop/zapret-runtime";
pub(super) const OLD_TABLE: &str = "ForkopKillswitch";
pub(super) const OLD_SERVERS: &str = "/etc/forkop/killswitch/dnsmasq.servers";
pub(super) const OLD_DIR: &str = "/etc/forkop/killswitch";
pub(super) const OLD_INCLUDE: &str = "/usr/share/nftables.d/ruleset-post/90-forkop-killswitch.nft";
pub(super) const OLD_KEEP: &str = "/lib/upgrade/keep.d/forkop-killswitch";
pub(super) const OLD_GUARD: &str = "ForkopVpnGuard";

pub(super) fn path(path: &str) -> String {
    format!("{}{path}", env_or("PROKOP_LEGACY_FORKOP_ROOT", ""))
}

pub(super) fn installed() -> bool {
    exists(path(INIT))
}
pub(super) fn backup_key(name: &str) -> String {
    format!("forkop_{name}")
}
pub(super) fn servers() -> String {
    path(OLD_SERVERS)
}
pub(super) fn managed_launcher(source: &str) -> bool {
    (source.contains(LAUNCHER) || source.contains("/zapret-manager/proxy/")) && !installed()
}

// DNS ownership requires the previous init script. Lifecycle guards also
// protect a live table left by an incomplete package removal.
pub(super) fn owns_dns() -> bool {
    installed() && active()
}
pub(super) fn active_reason() -> Option<&'static str> {
    let init = path(INIT);
    if !exists(&init) && !exists(path("/usr/lib/forkop")) && !exists(path("/var/run/forkop")) {
        return None;
    }
    if listed_table(TABLE) {
        return Some("nft table ForkopTable is present");
    }
    (exists(&init) && silent(command(&init, &["status"]).stdin(Stdio::null())))
        .then_some("/etc/init.d/forkop reports it running")
}
pub(super) fn active() -> bool {
    active_reason().is_some()
}
