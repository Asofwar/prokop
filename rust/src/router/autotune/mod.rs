use super::*;
pub(super) mod apply;
mod groups;
mod interrupt;
pub(super) mod isolation;
pub(super) mod manager;
mod policy;
mod watch;
use interrupt::Interrupt;
pub(super) mod catalog;
pub(super) mod contract;
pub(super) mod guard;
pub(super) mod probe;
pub(super) mod select;
pub(super) mod strategy;

fn singbox(sections: &[Value]) -> Value {
    match env_or("PROKOP_AUTOTUNE_SINGBOX_CONFIG", "") {
        path if path.is_empty() => routing::config::singbox(sections),
        path => read_json(path),
    }
}
fn tmp_prefix(kind: &str) -> String {
    format!(
        "{}/prokop-autotune-{kind}",
        env_or("PROKOP_AUTOTUNE_TMPDIR", "/tmp")
    )
}
fn tool(cmd: &mut Command) -> Value {
    // A nonzero exit may carry the diagnosis of a rejected transaction.
    cmd.stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(|r| serde_json::from_slice(&r.stdout).ok())
        .unwrap_or_default()
}
fn uncommitted() -> bool {
    fs::metadata(Path::new(&env_or("PROKOP_AUTOTUNE_UCI_SAVEDIR", "/tmp/.uci")).join("prokop"))
        .is_ok_and(|m| m.len() > 0)
}
fn at() -> u64 {
    now().as_secs()
}
fn result(state: &str, reason: &str) -> Value {
    json!({"status":state,"reason":reason})
}
fn current_config() -> Vec<Value> {
    routing::config::parse(&read(config_file()))
}
fn section<'a>(sections: &'a [Value], id: &str) -> Option<&'a Value> {
    sections
        .iter()
        .find(|s| s["type"] == "section" && s["name"] == id)
}
fn clock_bad() -> bool {
    diagnostics::clock::status()["state"] == "unsynced"
}
