//! A provider that answered 429 is left alone until the time it named.
//! Records live in RAM, one per source, and count uptime: a clock step
//! neither lifts nor prolongs a pause. Sources with one URL share it.
use super::*;
use storage::file;

/// The fetch status of a rate-limited source, next to curl's own codes.
pub(super) const LIMITED: u8 = 29;
const DEFAULT: u64 = 900;

/// `Sun, 06 Nov 1994 08:49:37 GMT`, the only form a server may generate.
fn epoch(date: &str) -> Option<u64> {
    let fields: Vec<_> = date.split([' ', ':']).filter(|s| !s.is_empty()).collect();
    let [_, day, month, year, hour, minute, second, "GMT"] = fields.as_slice() else {
        return None;
    };
    let month = "JanFebMarAprMayJunJulAugSepOctNovDec"
        .as_bytes()
        .chunks(3)
        .position(|m| m == month.as_bytes())? as u64;
    let within = |s: &str, low, high| decimal(s).filter(|n| (low..=high).contains(n));
    let day = within(day, 1, 31)?;
    let year = within(year, 1970, 9999)? - u64::from(month < 2);
    let time = within(hour, 0, 23)? * 3600 + within(minute, 0, 59)? * 60 + within(second, 0, 60)?;
    // Count years from March, so that a leap day is the last one.
    let days =
        year * 365 + year / 4 - year / 100 + year / 400 + (153 * ((month + 10) % 12) + 2) / 5 + day
            - 1;
    Some(days.checked_sub(719_468)? * 86400 + time)
}

/// Seconds to wait when the final response in a curl header dump is 429.
/// The server's own Date is the reference: the router clock may be wrong.
pub(super) fn delay(headers: &str) -> Option<u64> {
    let (mut code, mut after, mut date) = ("", "", "");
    for line in headers.lines() {
        if line.starts_with("HTTP/") {
            code = line.split_ascii_whitespace().nth(1).unwrap_or_default();
            (after, date) = ("", "");
        } else if let Some((key, value)) = line.split_once(':') {
            match key.to_ascii_lowercase().as_str() {
                "retry-after" => after = value.trim(),
                "date" => date = value.trim(),
                _ => (),
            }
        }
    }
    if code != "429" {
        return None;
    }
    let seconds = decimal(after).or_else(|| {
        epoch(after)?
            .checked_sub(epoch(date).unwrap_or_else(|| now().as_secs()))
            .filter(|n| *n > 0)
    });
    Some(seconds.unwrap_or(DEFAULT).clamp(60, 86400))
}

fn records(dir: &Path) -> Vec<(PathBuf, Value)> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "retry"))
        .map(|path| (path.clone(), read_json(path)))
        .collect()
}
fn left(record: &Value) -> u64 {
    record["until"]
        .as_u64()
        .unwrap_or_default()
        .saturating_sub(uptime())
}

/// Source id -> the wall-clock second its pause ends, for the dashboard.
pub(in crate::router) fn pauses() -> Value {
    let mut result = json!({});
    for (path, record) in records(&Paths::new().updates) {
        let id = path.file_stem().and_then(|s| s.to_str());
        if let Some(id) = id.filter(|_| left(&record) > 0) {
            result[id] = (now().as_secs() + left(&record)).into();
        }
    }
    result
}

impl Session<'_> {
    /// Seconds left. A manual update may ask once more, but only about a
    /// pause that another process recorded.
    pub(super) fn paused(&self, p: &Profile, manual: bool) -> u64 {
        let (expired, active): (Vec<_>, Vec<_>) = records(&self.dirs.updates)
            .into_iter()
            .partition(|(_, record)| left(record) == 0);
        for (path, _) in expired {
            remove_file(path);
        }
        let longest = active
            .into_iter()
            .filter(|(_, record)| {
                record["url"] == p.expected.url && (!manual || record.s("pid") == my_pid())
            })
            .max_by_key(|(_, record)| left(record));
        let Some((path, record)) = longest else {
            return 0;
        };
        // The dashboard shows the pause at every source it holds.
        let own = file(&self.dirs.updates, &p.id, "retry");
        if path != own {
            let _ = private_json(own, &record);
        }
        left(&record)
    }
    /// Records a 429 this process received; one it was told about by the
    /// prefetch index is on record already.
    pub(super) fn pause(&self, p: &Profile) {
        let seconds = self.client.retry.take();
        if seconds == 0 {
            return;
        }
        let record = json!({"url":p.expected.url,"pid":my_pid(),"until":uptime() + seconds});
        if private_json(file(&self.dirs.updates, &p.id, "retry"), &record).is_err() {
            log(
                "warn",
                "Could not record the pause of a subscription source",
            );
        }
    }
    pub(super) fn resume(&self, p: &Profile) {
        // Its own record may still name the URL this source had before.
        let own = file(&self.dirs.updates, &p.id, "retry");
        for (path, record) in records(&self.dirs.updates) {
            if path == own || record["url"] == p.expected.url {
                remove_file(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_final_response_sets_the_pause() {
        assert_eq!(epoch("Sun, 06 Nov 1994 08:49:37 GMT"), Some(784_111_777));
        assert_eq!(epoch("Thu, 29 Feb 2024 00:00:00 GMT"), Some(1_709_164_800));
        assert_eq!(epoch("Sun, 06 Foo 1994 08:49:37 GMT"), None);
        let limited = |headers: &str| delay(&format!("HTTP/2 429 \r\n{headers}\r\n"));
        assert_eq!(limited("Retry-After: 120\r\n"), Some(120));
        assert_eq!(
            limited("date: Sun, 06 Nov 1994 08:49:37 GMT\r\nretry-after: Sun, 06 Nov 1994 09:49:37 GMT\r\n"),
            Some(3600)
        );
        // Missing, unreadable, past and absurd values are all bounded.
        assert_eq!(limited(""), Some(DEFAULT));
        assert_eq!(limited("Retry-After: soon\r\n"), Some(DEFAULT));
        assert_eq!(
            limited("Retry-After: Sun, 06 Nov 1994 08:49:37 GMT\r\n"),
            Some(DEFAULT)
        );
        assert_eq!(limited("Retry-After: 0\r\n"), Some(60));
        assert_eq!(limited("Retry-After: 99999999\r\n"), Some(86400));
        // A redirect's header is not the answer of the final host.
        let hop = "HTTP/1.1 302 Found\r\nRetry-After: 7200\r\n\r\n";
        assert_eq!(
            delay(&format!(
                "{hop}HTTP/1.1 429 Too Many\r\nRetry-After: 90\r\n\r\n"
            )),
            Some(90)
        );
        assert_eq!(
            delay(&format!("{hop}HTTP/1.1 429 Too Many\r\n\r\n")),
            Some(DEFAULT)
        );
        assert_eq!(
            delay("HTTP/1.1 429 Slow\r\n\r\nHTTP/1.1 503 Down\r\n\r\n"),
            None
        );
    }
}
