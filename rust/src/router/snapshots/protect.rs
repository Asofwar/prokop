use super::*;

pub(super) fn apply_record() -> Option<Value> {
    let path = env_or(
        "PROKOP_AUTOTUNE_APPLY_STATE",
        "/etc/prokop/autotune-apply.json",
    );
    exists(&path).then(|| read_json(path))
}
pub(in crate::router) fn finished(phase: &str) -> bool {
    matches!(
        phase,
        "applied" | "rolled_back" | "failed" | "stale" | "no_change_required" | "needs_attention"
    )
}
pub(in crate::router) fn unresolved(record: &Value) -> bool {
    let phase = record.s("phase");
    !finished(&phase)
        || phase == "needs_attention"
        || phase == "failed" && record["rollback_available"] == true
}
pub(super) fn guard(router: &Router, remove: bool) -> bool {
    let cmd = if remove {
        "remove-dpi-transition-guard"
    } else {
        "ensure-dpi-transition-guard"
    };
    router.check("nft/apply", &[cmd, "ProkopConfigRestore"])
}
pub(super) fn guarded(router: &Router) -> bool {
    const NAME: &str = "ProkopConfigRestore";
    router
        .text("nft/apply", &["dpi-transition-guard-state", NAME], || {
            nft::dpi_state(NAME).into()
        })
        .trim()
        != "absent"
}

pub(super) struct Protection<'a> {
    router: &'a Router,
    working: String,
    applying: String,
    rollback: Option<String>,
    unnamed: Option<i64>,
    guard: Option<bool>,
}
impl<'a> Protection<'a> {
    pub fn load(router: &'a Router) -> Self {
        let mut rollback = None;
        let mut unnamed = None;
        if let Some(v) = apply_record() {
            let pre = v.s("pre_snapshot");
            if !v["phase"].is_string() {
                unnamed = Some(0)
            } else if valid_id(&pre) {
                if !v["mutation"].is_null() && (v["phase"] == "applied" || unresolved(&v)) {
                    rollback = Some(pre)
                }
            } else if unresolved(&v) {
                unnamed = Some(v["started_at"].as_i64().unwrap_or(0).saturating_sub(1))
            }
        }
        Self {
            router,
            working: pointer(LKG),
            applying: pointer(APPLY),
            rollback,
            unnamed,
            guard: None,
        }
    }
    pub fn reason(&mut self, item: &Value) -> Option<&'static str> {
        let id = item.s("id");
        if id == self.working {
            return Some("lkg_protected");
        }
        if self.rollback.as_ref() == Some(&id) {
            return Some("autotune_rollback_protected");
        }
        if id == self.applying {
            return Some("apply_snapshot_protected");
        }
        match item["reason"].as_str() {
            Some("before-autotune")
                if self
                    .unnamed
                    .is_some_and(|n| item.number("created_at", 0) >= n) =>
            {
                Some("autotune_rollback_protected")
            }
            Some("pre-restore" | "concurrent-change")
                if *self.guard.get_or_insert_with(|| guarded(self.router)) =>
            {
                Some("restore_guard_protected")
            }
            _ => None,
        }
    }
}
fn running_strategy(data: &str, mutation: &Value) -> bool {
    let (Some(name), Some(to)) = (mutation["section"].as_str(), mutation["to"].as_str()) else {
        return false;
    };
    let Some(rows) = schema::parse(data) else {
        return true;
    };
    rows.iter().any(|s| {
        let o = &s.options;
        s.kind == "section"
            && s.name.as_deref() == Some(name)
            && o.get("enabled").and_then(Value::as_str).is_none_or(yes)
            && o.get("action").and_then(Value::as_str) == Some("zapret")
            && o.get("nfqws_opt")
                .and_then(Value::as_str)
                .is_some_and(|raw| raw.split_whitespace().eq(to.split_whitespace()))
    })
}
pub(super) fn objection(router: &Router, data: &str) -> Option<&'static str> {
    let record = apply_record()?;
    let Some(phase) = record["phase"].as_str() else {
        return Some("autotune_apply_unreadable");
    };
    let change = &record["mutation"];
    if change.is_null() {
        return None;
    }
    if !finished(phase) && autotune::guard::held(router) {
        return Some("autotune_apply_in_progress");
    }
    let pending = unresolved(&record);
    if !pending && (phase != "applied" || record["lkg"] != "observation_pending") {
        return None;
    }
    let digest = hash(data);
    let matches = !digest.is_empty()
        && (record["candidate_hash"] == digest
            || !record["candidate_fingerprint"].is_null()
                && record["candidate_fingerprint"] == hash(&fingerprint(data)));
    if pending {
        (matches || record["applied"] != true && running_strategy(data, change))
            .then_some("autotune_apply_unresolved")
    } else {
        (matches || running_strategy(data, change)).then_some("autotune_observation_pending")
    }
}
