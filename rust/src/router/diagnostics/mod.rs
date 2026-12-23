use super::*;
pub(super) mod alice;
mod clash;
pub(super) use clash::query as clash_query;
pub(super) mod clock;
pub(super) mod connectivity;
pub(super) mod environment;
mod health;
mod history;
mod latency;
pub(super) mod runtime;

mod observed;
pub(super) mod service_probe;
pub(super) mod status;
pub(super) mod trace;
pub(super) mod traffic;
pub(super) use health::{action as health_status, read_health};
pub(super) use history::prune as prune_history;
fn parsed(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_default()
}
