//! Count successful, scheduled recovery checks for a single candidate.
use super::*;

pub(super) fn threshold(options: &Value, key: &str) -> Option<u64> {
    let raw = options.opt(key, "1");
    decimal(&raw).filter(|v| (1..=10).contains(v) && !raw.starts_with('0'))
}

#[derive(Default)]
pub(super) struct Recovery<T> {
    candidate: Option<T>,
    successes: u64,
}

impl<T: PartialEq + serde::Serialize> Recovery<T> {
    pub fn reset(&mut self) {
        self.candidate = None;
        self.successes = 0;
    }

    // Call once per recovery cycle, never when reporting or probing the active route.
    pub fn ready(&mut self, candidate: Option<T>, threshold: u64) -> bool {
        if self.candidate != candidate || candidate.is_none() {
            self.reset();
        }
        self.candidate = candidate;
        if self.candidate.is_some() {
            self.successes += 1;
            if self.successes >= threshold {
                self.reset();
                return true;
            }
        }
        false
    }

    pub fn status(&self, threshold: u64) -> Option<Value> {
        self.candidate.as_ref().map(|candidate| {
            json!({
                "reason": "awaiting_recovery", "candidate": candidate,
                "successes": self.successes, "threshold": threshold
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_limits_and_legacy_default() {
        assert_eq!(threshold(&json!({}), "n"), Some(1));
        assert_eq!(threshold(&json!({"n":"10"}), "n"), Some(10));
        for value in ["", " 1", "0", "01", "11", "-2", "1.0", "abc"] {
            assert_eq!(threshold(&json!({"n":value}), "n"), None, "{value}");
        }
        let mut count = Recovery::default();
        assert!(count.ready(Some("a"), 1));
        assert!(count.status(1).is_none());
    }
}
