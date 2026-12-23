//! A single DNS/HTTP budget per configuration, shared by URLTest and
//! Priority. Only globally routable addresses leave the router. Results are
//! keyed by server, never by the user-visible (and renameable) tag.
use super::*;
use std::net::IpAddr;
use std::time::{Duration, Instant};

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => !matches!(
            v.octets(),
            [0 | 10 | 127 | 224.., ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 168, ..]
                | [192, 0, 0 | 2, _]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        IpAddr::V6(v) => {
            let [first, second, ..] = v.segments();
            (0x2000..=0x3fff).contains(&first) && (first, second) != (0x2001, 0xdb8)
        }
    }
}

fn server(value: &str) -> String {
    let s = value.trim();
    let raw = s
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .unwrap_or(s);
    raw.to_ascii_lowercase()
}

fn hostname(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=253).contains(&bytes.len())
        && (bytes[0].is_ascii_alphanumeric() || bytes[0] == b'_')
        && !name.ends_with('-')
        && bytes
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
        && !bytes.iter().all(|c| c.is_ascii_digit() || *c == b'.')
}

fn dig(host: &str, resolver: Option<IpAddr>, v4: bool) -> Option<IpAddr> {
    let mut cmd = command("dig", &["+short"]);
    if let Some(ip) = resolver {
        cmd.arg(format!("@{ip}"));
    }
    let data = capture(cmd.args([host, if v4 { "A" } else { "AAAA" }, "+time=2", "+tries=1"]))?;
    data.lines()
        .filter_map(|l| l.trim().parse::<IpAddr>().ok())
        .find(|ip| ip.is_ipv4() == v4)
}

fn resolve(host: &str, clock: &Budget) -> Option<IpAddr> {
    if let Some(ip) = dig(host, None, true) {
        return Some(ip);
    }
    if clock.expired() {
        return None;
    }
    if let Some(ip) = dig(host, None, false) {
        return Some(ip);
    }
    if clock.expired() {
        return None;
    }
    cache::answer(
        &output("nslookup", &["-timeout=2", host]),
        cache::AnswerOrder::First,
    )
}

struct Budget {
    started: Instant,
    limit: Duration,
}
impl Budget {
    fn new() -> Self {
        let secs = number_env("PROKOP_COUNTRY_BUDGET_SECONDS", 20);
        Self {
            started: Instant::now(),
            limit: Duration::from_secs(if secs == 0 { 20 } else { secs }),
        }
    }
    fn remaining(&self) -> Duration {
        self.limit.saturating_sub(self.started.elapsed())
    }
    fn expired(&self) -> bool {
        self.remaining().is_zero()
    }
}

#[derive(Default)]
pub(super) struct Lookup {
    budget: Option<Budget>,
    addresses: HashMap<String, Option<IpAddr>>,
    sent: HashSet<IpAddr>,
    countries: HashMap<IpAddr, String>,
    resolve_service: Option<String>,
    stopped: bool,
    previous_call: Option<Instant>,
}

impl Lookup {
    pub(super) fn used(&self) -> bool {
        self.budget.is_some()
    }
    fn resolve(&mut self, names: &[&str]) {
        let clock = self.budget.get_or_insert_with(Budget::new);
        for (i, batch) in names.chunks(16).enumerate() {
            if clock.expired() {
                eprintln!("Server country lookup ran out of time; {} servers left without a country until the next reload",names.len()-i*16);
                return;
            }
            // BusyBox DNS commands can block. Use bounded batches and no
            // shell or per-host temporary files. An A answer skips AAAA.
            let clock = &*clock;
            std::thread::scope(|scope| {
                let jobs: Vec<_> = batch
                    .iter()
                    .map(|&name| {
                        (
                            name,
                            std::thread::Builder::new()
                                .stack_size(128 * 1024)
                                .spawn_scoped(scope, move || resolve(name, clock)),
                        )
                    })
                    .collect();
                for (name, job) in jobs {
                    let ip = job
                        .ok()
                        .and_then(|j| j.join().ok())
                        .flatten()
                        .filter(|&ip| public(ip));
                    self.addresses.insert(name.to_owned(), ip);
                }
            });
        }
    }
    fn endpoint(&mut self, url: &str, bootstrap: &str) -> bool {
        if self.resolve_service.is_some() {
            return true;
        }
        let host = dns::host(url);
        let resolver = server(bootstrap.split('#').next().unwrap_or_default())
            .parse::<IpAddr>()
            .ok();
        if resolver.is_none() || host.parse::<IpAddr>().is_ok() {
            return true;
        }
        if hostname(&host.to_ascii_lowercase()) {
            if let Some(ip) = dig(host, resolver, true).filter(|&ip| public(ip)) {
                let port = dns::port(url, if url.starts_with("https:") { 443 } else { 80 });
                self.resolve_service = Some(format!("{host}:{port}:{ip}"));
                return true;
            }
        }
        eprintln!("Server country service host resolution failed");
        false
    }
    fn lookup(&mut self, ips: &[IpAddr], bootstrap: &str) {
        if ips.is_empty() || self.stopped {
            return;
        }
        let url = env_or("PROKOP_COUNTRY_IS_URL", "https://api.country.is/");
        for batch in ips.chunks(100) {
            if self.budget.get_or_insert_with(Budget::new).expired() {
                break;
            }
            if !self.endpoint(&url, bootstrap) {
                self.stopped = true;
                return;
            }
            let Some(clock) = self.budget.as_ref() else {
                return;
            };
            if let Some(last) = self.previous_call {
                let delay = Duration::from_secs(1).saturating_sub(last.elapsed());
                if delay >= clock.remaining() {
                    self.stopped = true;
                    return;
                }
                std::thread::sleep(delay);
            }
            let remaining = clock.remaining();
            if remaining.is_zero() {
                break;
            }
            let Ok(body) = Temp::new() else {
                self.stopped = true;
                return;
            };
            let timeout = format!("{:.3}", remaining.as_secs_f64().clamp(0.001, 10.0));
            let mut curl = command(
                "curl",
                &[
                    "-q",
                    "-sS",
                    "--globoff",
                    "-m",
                    &timeout,
                    "--max-filesize",
                    "262144",
                    "-o",
                    &body.0,
                    "-w",
                    "%{http_code}",
                    "-H",
                    "Content-Type: application/json",
                    "-d",
                    &json_text(&json!(batch)),
                ],
            );
            if let Some(value) = &self.resolve_service {
                curl.args(["--resolve", value]);
            }
            let http = capture(curl.args(["--", &url])).unwrap_or_default();
            self.previous_call = Some(Instant::now());
            let data = read_json(&body.0);
            if http.trim() == "429"
                || data["error"]["code"] == "rate_limit"
                || data["code"] == "rate_limit"
                || data["error"] == "rate_limit"
            {
                eprintln!("Server country lookup is rate-limited");
                self.stopped = true;
                return;
            }
            if http.trim() != "200" || !data.is_array() {
                eprintln!("Server country lookup failed");
                continue;
            }
            for record in values(&data) {
                let Ok(ip) = record.s("ip").parse::<IpAddr>() else {
                    continue;
                };
                let cc = record.s("country");
                if batch.contains(&ip)
                    && cc.len() == 2
                    && cc.bytes().all(|c| c.is_ascii_alphabetic())
                {
                    self.countries.insert(ip, cc.to_ascii_uppercase());
                }
            }
        }
    }
    pub(super) fn detect(&mut self, servers: &Value, previous: &Value, bootstrap: &str) -> Value {
        let mut result = json!({});
        let mut cached = HashMap::new();
        if let Some(old) = previous["servers"].as_object() {
            for (tag, value) in old {
                let cc = previous["outboundMetadata"]["countries"].s(tag);
                if !cc.is_empty() {
                    cached.insert(server(&text(value)), cc.to_ascii_uppercase());
                }
            }
        }
        let Some(servers) = servers.as_object() else {
            return result;
        };
        let mut pending = Vec::new();
        let mut seen = HashSet::new();
        for (tag, value) in servers {
            let name = server(&text(value));
            let literal = name.parse::<IpAddr>().ok();
            if !literal.map_or_else(|| hostname(&name), public) {
                continue;
            }
            if let Some(cc) = cached.get(&name) {
                result[tag] = cc.as_str().into();
                continue;
            }
            if let Some(ip) = literal {
                self.addresses.insert(name.clone(), Some(ip));
            }
            pending.push((tag, name));
        }
        let mut names = Vec::new();
        for (_, name) in &pending {
            if !self.addresses.contains_key(name) && seen.insert(name) {
                names.push(name.as_str());
            }
        }
        if !names.is_empty() && !self.stopped {
            self.resolve(&names);
        }
        let ips: Vec<_> = pending
            .iter()
            .filter_map(|(_, name)| self.addresses.get(name).copied().flatten())
            .filter(|&ip| self.sent.insert(ip))
            .collect();
        self.lookup(&ips, bootstrap);
        for (tag, name) in pending {
            if let Some(cc) = self
                .addresses
                .get(&name)
                .and_then(|ip| ip.as_ref())
                .and_then(|ip| self.countries.get(ip))
            {
                result[tag] = cc.as_str().into();
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_literals_and_cli_options_never_reach_a_resolver() {
        let mut lookup = Lookup::default();
        let result=lookup.detect(&json!({"private":"192.168.4.1","nat":"100.125.1.1","fake":"198.19.0.1","v6":"[fc00::1]","doc":"2001:db8::1","invalid":"-f/etc/file","opt":"node -f","numeric":"127.1","cached":"A.example"}),&json!({"servers":{"old":"a.EXAMPLE"},"outboundMetadata":{"countries":{"old":"de"}}}),"");
        assert_eq!(result, json!({"cached":"DE"}));
        assert!(!lookup.used());
    }
}
