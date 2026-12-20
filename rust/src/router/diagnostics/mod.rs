use super::*;
pub(super) mod alice;
mod clash;
pub(super) mod clock;
pub(super) mod connectivity;
pub(super) mod environment;
mod health;
mod history;
mod latency;
pub(super) mod runtime;

fn state(router: &Router, args: &[&str]) -> Command {
    optional_module(router, "PROKOP_SERVICE_STATE_UC", "service/state", args)
}
mod observed;
pub(super) mod service_probe;
pub(super) mod status;
pub(super) mod trace;
pub(super) mod traffic;
pub(super) use health::action as health_status;
fn parsed(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_default()
}
