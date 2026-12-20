//! Replace one marked cron entry while preserving unrelated tasks. Restore
//! the original only when crontab left a strict prefix of our own write.
use super::*;
pub(super) fn file() -> String {
    env_or("PROKOP_CRONTAB_FILE", "/etc/crontabs/root")
}
pub(super) fn rewrite(program: &str, marker: &str, line: Option<&str>) -> Value {
    rewrite_in(
        program,
        marker,
        line,
        &format!("{}/prokop-cron", env_or("TMP_DIR", "/tmp")),
    )
}
pub(super) fn rewrite_in(program: &str, marker: &str, line: Option<&str>, prefix: &str) -> Value {
    let path = file();
    let fail = |reason: &str| json!({"status":"failed","reason":reason});
    let original = match fs::read_to_string(&path) {
        Ok(data) => data,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        _ => return fail("crontab_unreadable"),
    };
    let mut text = String::new();
    for old in original
        .split_terminator('\n')
        .filter(|s| !s.contains(marker))
    {
        text.push_str(old);
        text.push('\n');
    }
    if let Some(new) = line {
        text.push_str(&format!("{new} {marker}\n"));
    }
    let ok = |changed: bool| json!({"status":"ok","enabled":line.is_some(),"changed":changed});
    if text == original {
        return ok(false);
    }
    let template = format!("{prefix}.XXXXXX");
    let tmp = Temp(output("mktemp", &[&template]).trim().into());
    let store = |s: &str| {
        !tmp.0.is_empty()
            && checked_file(&tmp.0, s).is_ok()
            && fs::read_to_string(&tmp.0).is_ok_and(|v| v == s)
    };
    if !store(&text) {
        return fail("tempfile_unavailable");
    }
    if read(&path) != original {
        return fail("crontab_changed");
    }
    if !quiet(program, &[&tmp.0]) {
        return fail("crontab_failed");
    }
    let written = fs::read_to_string(&path).ok();
    if written.as_ref() == Some(&text) {
        return ok(true);
    }
    if written.as_deref().unwrap_or_default() == original {
        return fail("crontab_not_written");
    }
    if !written.is_some_and(|v| v.len() < text.len() && text.starts_with(&v)) {
        return fail("crontab_changed");
    }
    let restored = store(&original)
        && quiet(program, &[&tmp.0])
        && fs::read_to_string(path).is_ok_and(|v| v == original);
    json!({"status":"failed","reason":"crontab_incomplete","restored":restored})
}
