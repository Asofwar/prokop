//! Native forwarding has two independent resources: policy routes and
//! procd DNS listeners. Keep the prior manifests until nft and sing-box
//! have both accepted the new configuration.
use super::*;
use std::time::Duration;
const SERVICE: &str = "prokop-native-dns";

pub(super) struct Native {
    before: Value,
    wanted: Value,
    previous_dns: Value,
}

fn routes_path() -> PathBuf {
    state_dir().join("native-routes.json")
}
fn dns_path() -> PathBuf {
    state_dir().join("native-dns.json")
}
fn active(s: &Value) -> bool {
    s.flag("enabled", true) && s["dns_mode"] == "native"
}

fn manifest(path: PathBuf) -> Result<Value> {
    if !path.exists() {
        return Ok(json!({}));
    }
    let value = read_json(path);
    require(value.is_object())?;
    Ok(value)
}

fn routes() -> Result<Value> {
    let rows = manifest(routes_path())?;
    for (key, row) in rows.as_object().into_iter().flatten() {
        let id = key
            .parse::<u32>()
            .ok()
            .filter(|n| (100000..170000).contains(n))
            .ok_or_else(failed)?;
        let dev = row.s("dev");
        require(
            dev.len() <= 15
                && dev
                    .as_bytes()
                    .first()
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
                && dev
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                && &row.s("table") == key
                && row["mark"] == format!("0x{:08x}", 0x10000000 + id - 100000),
        )?;
    }
    Ok(rows)
}

fn save(path: PathBuf, rows: &Value) -> Result<()> {
    if rows.as_object().is_some_and(|m| m.is_empty()) {
        if path.exists() {
            fs::remove_file(path)?;
        }
    } else {
        replace(&path, json_text(rows).as_bytes(), 0o600)?;
    }
    Ok(())
}
fn families() -> &'static [&'static str] {
    if ipv6_available() {
        &["-4", "-6"]
    } else {
        &["-4"]
    }
}
fn routing_program() -> Result<&'static str> {
    let ip = ip_command::resolve();
    ip.path().ok_or_else(|| fatal(&ip.describe()))
}

fn change(program: &str, family: &str, cmd: &str, quiet: bool) -> bool {
    let mut c = Command::new(program);
    c.arg(family).args(cmd.split_ascii_whitespace());
    if quiet {
        c.stderr(Stdio::null());
    }
    execute(&mut c) == 0
}
fn commands(row: &Value) -> [String; 3] {
    let (dev, table, mark) = (row.s("dev"), row.s("table"), row.s("mark"));
    [
        format!("route add unreachable default metric 42760 table {table} proto 241"),
        format!("route add default dev {dev} table {table} proto 241"),
        format!("rule add pref 104 fwmark {mark} table {table} protocol 241"),
    ]
}

fn rollback(keep: &Value) -> Result<()> {
    let current = routes()?;
    // Keep the ownership manifest if there is no way to remove the rules.
    if current == *keep {
        return Ok(());
    }
    let program = routing_program()?;
    for (key, row) in current.as_object().into_iter().flatten() {
        if !keep[key].is_null() {
            continue;
        }
        for family in families() {
            for rule in commands(row).iter().rev() {
                change(program, family, &rule.replacen(" add ", " del ", 1), true);
            }
        }
    }
    save(routes_path(), keep)
}

fn ensure_free(program: &str, row: &Value) -> Result<()> {
    let key = row.s("table");
    let mark = format!("fwmark {}", row.s("mark"));
    for family in families() {
        let existing = output(program, &[family, "route", "show", "table", &key]);
        let rules = capture(&mut command(program, &[family, "rule", "show"])).ok_or_else(failed)?;
        require(
            existing.trim().is_empty()
                && !rules.contains(&mark)
                && !rules
                    .split_ascii_whitespace()
                    .collect::<Vec<_>>()
                    .windows(2)
                    .any(|w| w[0] == "lookup" && w[1] == key),
        )?;
    }
    Ok(())
}
fn install(program: &str, row: &Value, known: bool) -> Result<()> {
    let (dev, key, mark) = (row.s("dev"), row.s("table"), row.s("mark"));
    for family in families() {
        let mut present = [false; 3];
        if known {
            let text = output(
                program,
                &[family, "route", "show", "table", &key, "proto", "241"],
            );
            present[0] = text
                .lines()
                .any(|s| s.starts_with("unreachable default ") && s.contains("metric 42760"));
            present[1] = text.contains(&format!("default dev {dev} "));
            present[2] = output(program, &[family, "rule", "show", "pref", "104"])
                .contains(&format!("fwmark {mark} lookup {key} proto 241"));
        }
        for (cmd, exists) in commands(row).iter().zip(present) {
            if !exists {
                require(change(program, family, cmd, false))?;
            }
        }
    }
    Ok(())
}
#[cfg(feature = "test-fixtures")]
pub(super) fn test_routes(sections: &[Value]) -> Result<Value> {
    if sections.is_empty() {
        rollback(&json!({}))?;
        return Ok(json!({}));
    }
    prepare_routes(sections).map(|(_, wanted)| wanted)
}

fn prepare_routes(sections: &[Value]) -> Result<(Value, Value)> {
    let before = routes()?;
    let mut all = before.clone();
    let mut wanted = json!({});
    for row in sections
        .iter()
        .map(|s| &s["__inputs"]["tunnel"])
        .filter(|row| row.is_object())
    {
        let key = row.s("table");
        require(all[&key].is_null() || all[&key]["dev"] == row["dev"])?;
        all[&key] = row.clone();
        wanted[&key] = row.clone();
    }
    if all.as_object().is_some_and(|m| m.is_empty()) {
        return Ok((before, wanted));
    }
    let program = routing_program()?;
    for (key, row) in wanted.as_object().into_iter().flatten() {
        if before[key].is_null() {
            ensure_free(program, row)?;
        }
    }
    save(routes_path(), &all)?;
    for (key, row) in wanted.as_object().into_iter().flatten() {
        if let Err(err) = install(program, row, !before[key].is_null()) {
            let _ = rollback(&before);
            return Err(err);
        }
    }
    Ok((before, wanted))
}

pub(super) fn listeners(sections: &[Value]) -> Value {
    let mut result = json!({});
    let table = env_or("NFT_TABLE_NAME", "ProkopTable");
    for s in sections.iter().filter(|s| active(s)) {
        let port = native_port(&s.s(".name"));
        let mut sets = Vec::new();
        for name in ["ProkopNativeGuard", table.as_str()] {
            if name == "ProkopNativeGuard" && !s.on("kill_switch") {
                continue;
            }
            for family in [4, 6] {
                sets.push(format!(
                    "{family}#inet#{name}#prokop_native_{port}_{family}"
                ));
            }
        }
        result[format!("dns_{port}")] = json!({"command":["/usr/sbin/dnsmasq","--keep-in-foreground","--conf-file=/dev/null",
            "--pid-file=","--no-hosts","--no-resolv","--cache-size=0","--bind-interfaces","--listen-address=127.0.0.44",format!("--port={port}"),
            "--server=127.0.0.43#1605",format!("--nftset=/#/{}",sets.join(","))],"respawn":["3600","5","0"]});
    }
    result
}
fn apply(rows: &Value, force: bool) -> Result<()> {
    let names = rows.as_object().ok_or_else(failed)?;
    if !force && names.is_empty() && !dns_path().exists() {
        return Ok(());
    }
    if !names.is_empty() {
        require(output("dnsmasq", &["--version"]).contains(" nftset "))?;
    }
    let request = json_text(&json!({"name":SERVICE,"instances":rows}));
    require(
        execute(command("ubus", &["call", "service", "set", &request]).stdout(Stdio::null())) == 0,
    )?;
    if !names.is_empty() {
        let query = json_text(&json!({"name":SERVICE}));
        let ready = (0..20).any(|_| {
            std::thread::sleep(Duration::from_millis(100));
            let text = output("ubus", &["call", "service", "list", &query]);
            serde_json::from_str::<Value>(&text).is_ok_and(|v| {
                names
                    .keys()
                    .all(|key| v[SERVICE]["instances"][key]["running"] == true)
            })
        });
        require(ready)?;
    }
    save(dns_path(), rows)
}

impl Native {
    pub fn prepare(sections: &[Value]) -> Result<Option<Self>> {
        if !routes_path().exists() && !dns_path().exists() && !sections.iter().any(active) {
            return Ok(None);
        }
        let (before, wanted) = prepare_routes(sections).inspect_err(|_| {
            log(
                "fatal",
                "Could not prepare Native VPN routes. Check the tunnel and routing tables.",
            )
        })?;
        let dns = manifest(dns_path()).and_then(|previous| {
            if let Err(err) = apply(&listeners(sections), false) {
                let _ = apply(&previous, true);
                return Err(err);
            }
            Ok(previous)
        });
        match dns {
            Ok(previous_dns) => Ok(Some(Self {
                before,
                wanted,
                previous_dns,
            })),
            Err(err) => {
                log(
                    "fatal",
                    "Native DNS needs dnsmasq-full with nftset and procd.",
                );
                let _ = rollback(&before);
                Err(err)
            }
        }
    }
    pub fn finish(self, success: bool) -> Result<()> {
        let routes = rollback(if success { &self.wanted } else { &self.before });
        if !success {
            apply(&self.previous_dns, false)?;
        }
        routes
    }
    pub fn clear() -> Result<()> {
        let dns = apply(&json!({}), false);
        dns.and(rollback(&json!({})))
    }
}
