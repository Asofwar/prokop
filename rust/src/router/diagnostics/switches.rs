//! One confirmed change per controller in RAM, independent of the repair budget.
//! Never copy node names, DNS addresses, URLs or command output to this view.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::router) enum Controller {
    Priority,
    Bootstrap,
    Dns,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Change {
    Failover,
    Recovery,
    Faster,
    AppDegraded,
}

#[derive(Serialize, Deserialize)]
struct Event {
    action: Controller,
    result: Change,
    at: i64,
}

impl Controller {
    fn file(self) -> PathBuf {
        state_dir().join(match self {
            Self::Priority => "last-priority-switch.json",
            Self::Bootstrap => "last-bootstrap-switch.json",
            Self::Dns => "last-dns-switch.json",
        })
    }

    pub(in crate::router) fn record(self, reason: &str) {
        let result = match reason {
            "active_dead" | "transport_failed" | "transport_fallback" => Change::Failover,
            "recovery" | "higher_priority" => Change::Recovery,
            "faster" => Change::Faster,
            "app_degraded" => Change::AppDegraded,
            _ => return,
        };
        let event = Event {
            action: self,
            result,
            at: ui::seconds(),
        };
        let _ = private_json(self.file(), &json!(event));
    }
}

pub(super) fn recent() -> Vec<impl Serialize> {
    [Controller::Priority, Controller::Bootstrap, Controller::Dns]
        .into_iter()
        .filter_map(|k| serde_json::from_value::<Event>(bounded_json(k.file(), 512)).ok())
        .collect()
}
