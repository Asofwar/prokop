//! A local rule set is opaque unless it has only destination matchers.
//! Bound total sing-box time even if a generated route names many lists.
use super::*;
use ruleset_cache::{files, shape};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Answer {
    No,
    Unknown,
    Hit,
}
struct Known {
    signature: String,
    plain: bool,
    answers: HashMap<String, Answer>,
}
pub(super) struct Lists {
    known: HashMap<(String, String), Known>,
    left: Duration,
    remaining: Option<Duration>,
    timeout: Duration,
}
fn seconds(key: &str, default: u64) -> Duration {
    Duration::from_secs(
        decimal(&env_or(key, ""))
            .filter(|&s| s > 0)
            .unwrap_or(default),
    )
}
impl Default for Lists {
    fn default() -> Self {
        Self {
            known: HashMap::new(),
            left: Duration::ZERO,
            remaining: None,
            timeout: seconds("PROKOP_RULESET_MATCH_TIMEOUT", 5),
        }
    }
}
impl Lists {
    pub fn reset(&mut self) {
        self.left = seconds("PROKOP_RULESET_MATCH_BUDGET", 6)
    }
    pub fn limit(&mut self, time: u64) {
        self.remaining = Some(Duration::from_secs(time))
    }
    fn time(&self) -> Duration {
        self.left.min(self.remaining.unwrap_or(Duration::MAX))
    }
    fn spend(&mut self, start: Instant) {
        let elapsed = start.elapsed();
        self.left = self.left.saturating_sub(elapsed);
        if let Some(rem) = &mut self.remaining {
            *rem = rem.saturating_sub(elapsed)
        }
    }
    pub fn holds(&mut self, entry: &Value, query: &str) -> Answer {
        let format = entry.opt("format", "source");
        let path = entry.s("path");
        if entry["type"] != "local"
            || !matches!(format.as_str(), "source" | "binary")
            || path.is_empty()
        {
            return Answer::Unknown;
        }
        let key = (format, path);
        let file = Path::new(&key.1);
        let Some(signature) = files::signature(file) else {
            return Answer::Unknown;
        };
        if !self
            .known
            .get(&key)
            .is_some_and(|k| k.signature == signature)
        {
            let shape = if key.0 == "binary" {
                files::recorded(file, &signature)
            } else {
                if self.time().as_secs() == 0 {
                    return Answer::Unknown;
                }
                let start = Instant::now();
                let shape = shape::read(file);
                self.spend(start);
                shape
            };
            self.known.insert(
                key.clone(),
                Known {
                    signature,
                    plain: shape == Some("plain"),
                    answers: HashMap::new(),
                },
            );
        }
        let entry = &self.known[&key];
        if !entry.plain {
            return Answer::Unknown;
        }
        if let Some(v) = entry.answers.get(query) {
            return *v;
        }
        let budget = self.time().min(self.timeout).as_secs();
        if budget == 0 {
            return Answer::Unknown;
        }
        let start = Instant::now();
        let result =
            probe(&key.0, &key.1, query, Duration::from_secs(budget)).unwrap_or(Answer::Unknown);
        self.spend(start);
        if let Some(known) = self.known.get_mut(&key) {
            if files::signature(file).as_ref() != Some(&known.signature) {
                return Answer::Unknown;
            }
            known.answers.insert(query.into(), result);
        }
        result
    }
}
fn probe(format: &str, path: &str, query: &str, timeout: Duration) -> Option<Answer> {
    let tmp = Temp::new().ok()?;
    let output = OpenOptions::new().write(true).open(&tmp.0).ok()?;
    let mut child = command(
        &env_or("PROKOP_RULESET_MATCH_BIN", "/usr/bin/sing-box"),
        &["rule-set", "match", "-f", format, path, query],
    )
    .stdin(Stdio::null())
    .stdout(output.try_clone().ok()?)
    .stderr(output)
    .spawn()
    .ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut answer = Answer::No;
    use std::io::{BufRead, BufReader};
    for line in BufReader::new(fs::File::open(&tmp.0).ok()?).lines() {
        let text = line.ok()?;
        if text.is_empty() {
            continue;
        }
        if !text.starts_with("match rules.[") {
            return None;
        }
        answer = Answer::Hit;
    }
    Some(answer)
}
