//! Build each resolver from the pre-Prokop upstreams. Never loop a standby
//! resolver back into the failed sing-box listener.
use super::*;

fn dnsmasq_key(key: &str) -> String {
    format!("dhcp.@dnsmasq[0].{key}")
}
pub(super) fn option(db: &mut uci::Cursor, key: &str) -> String {
    db.get(&dnsmasq_key(key)).unwrap_or_default()
}
fn previous(db: &mut uci::Cursor, key: &str) -> String {
    let value = option(db, &format!("prokop_{key}"));
    if value.is_empty() {
        option(db, &compat::backup_key(key))
    } else {
        value
    }
}
fn forwarded(s: &str) -> bool {
    s.strip_prefix(&dns_address())
        .is_some_and(|tail| tail.is_empty() || tail.starts_with('#'))
}
pub(super) fn forwarding(db: &mut uci::Cursor) -> bool {
    option(db, "server").split_ascii_whitespace().any(forwarded)
}
fn server(s: &str) -> bool {
    let (host, port) = s.split_once('#').map_or((s, None), |(h, p)| (h, Some(p)));
    !host.is_empty()
        && !host.contains(char::is_whitespace)
        && port.is_none_or(|p| decimal(p).is_some())
}
fn safe_word(s: &str, extras: &[u8]) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || extras.contains(&b))
}

fn upstream(settings: &Value, db: &mut uci::Cursor) -> String {
    let mut out = String::from("cache-size=1000\nmax-ttl=30\nmax-cache-ttl=30\n");
    for name in settings
        .opt("source_network_interfaces", "br-lan")
        .split_ascii_whitespace()
    {
        if safe_word(name, b"_.@-") {
            out.push_str(&format!("interface={name}\n"));
        }
    }
    let live = option(db, "server");
    let backup = previous(db, "server");
    let mut servers = backup
        .split_ascii_whitespace()
        .filter(|v| !forwarded(v))
        .collect::<Vec<_>>();
    if servers.is_empty() {
        servers = live
            .split_ascii_whitespace()
            .filter(|v| !forwarded(v))
            .collect();
    }
    let mut disabled = previous(db, "noresolv");
    if disabled.is_empty() && !live.split_ascii_whitespace().any(forwarded) {
        disabled = option(db, "noresolv");
    }
    if disabled == "1" {
        out.push_str("no-resolv\n");
    } else {
        let file = option(db, "resolvfile");
        let file = if file.is_empty() || file.contains(['\n', '\r']) {
            "/tmp/resolv.conf.d/resolv.conf.auto"
        } else {
            &file
        };
        out.push_str(&format!("resolv-file={file}\n"));
    }
    for name in servers {
        if server(name) {
            out.push_str(&format!("server={name}\n"));
        }
    }
    let domain = option(db, "domain");
    let domain = if domain.is_empty() { "lan" } else { &domain };
    if safe_word(domain, b"_.-") {
        out.push_str(&format!("server=/{domain}/127.0.0.1\n"));
    }
    out
}
fn header(title: &str, port: &str, upstream: &str) -> String {
    format!("# Prokop VPN kill-switch {title}. Generated; do not edit.\nno-hosts\nbind-dynamic\nport={port}\n{upstream}")
}
fn apply_diff(out: &mut String, main: &str, group: &Value) {
    let removed = group
        .items("removed")
        .iter()
        .filter_map(Value::as_str)
        .collect::<HashSet<_>>();
    for line in main
        .lines()
        .filter(|s| !s.is_empty() && !removed.contains(s))
    {
        out.push_str(line);
        out.push('\n');
    }
    for line in group.items("added").iter().filter_map(Value::as_str) {
        let domain = line
            .strip_prefix("server=/")
            .and_then(|s| s.trim_end_matches('#').strip_suffix('/'));
        if domain
            .is_some_and(|s| safe_word(s, b"_.-") && !s.bytes().any(|c| c.is_ascii_uppercase()))
            && !line.ends_with("##")
        {
            out.push_str(line);
            out.push('\n');
        }
    }
}
pub(super) fn instance(path: &Path, procd: bool) -> Result<()> {
    if procd {
        let name = path
            .file_stem()
            .and_then(|n| n.to_str())
            .ok_or_else(failed)?;
        require(
            !path
                .as_os_str()
                .as_encoded_bytes()
                .iter()
                .any(|c| matches!(c, b'\n' | b'\r' | b'\t')),
        )?;
        print!("{name}\t");
    }
    println!("{}", path.display());
    Ok(())
}

pub(super) fn prune(dir: &Path, keep: &HashSet<String>) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let file = e.file_name();
        let Some(name) = file.to_str() else {
            continue;
        };
        if name
            .strip_prefix("exempt-")
            .and_then(|s| s.strip_suffix(".conf"))
            .and_then(decimal)
            .is_some()
            && !keep.contains(name)
        {
            remove_file(e.path());
        }
    }
}
impl Switch<'_> {
    pub(super) fn standby(&self, path: &Path) -> Result<()> {
        let upstream = upstream(&self.router.settings()?, &mut self.router.cursor()?);
        let mut body = header("standby resolver", &standby_port(), &upstream);
        body.push_str(&fs::read_to_string(&self.standby).unwrap_or_else(|_| read(&self.blocked)));
        require(atomic(path, &body))
    }
    pub(super) fn write_groups(&self, dir: PathBuf, procd: bool) -> Result<()> {
        let settings = self.router.settings()?;
        let mut keep = HashSet::new();
        let data = self.valid_exempt().filter(|v| {
            !settings.on("dont_touch_dhcp")
                && hash_file(&self.blocked.to_string_lossy()).as_deref()
                    == v["blocked_md5"].as_str()
        });
        if let Some(data) = data {
            if data.s("fingerprint") == fingerprint(&self.sections()?) {
                if let Ok(main) = fs::read_to_string(&self.blocked) {
                    let upstream = upstream(&settings, &mut self.router.cursor()?);
                    for (i, g) in data.items("groups").iter().take(MAX_GROUPS).enumerate() {
                        let name = format!("exempt-{i}.conf");
                        let path = dir.join(&name);
                        let mut body = header(
                            "resolver for excluded devices",
                            &exempt_port(i).to_string(),
                            &upstream,
                        );
                        body.push_str(&format!(
                            "address=/{}/127.0.0.1\n",
                            probe_name(i, &data.s("sig"))
                        ));
                        apply_diff(&mut body, &main, g);
                        if atomic(&path, &body) {
                            keep.insert(name);
                            instance(&path, procd)?;
                        }
                    }
                }
            }
        }
        prune(&dir, &keep);
        Ok(())
    }
}
