//! Conservative per-protocol packet limits for both production and trial
//! queues. None means there is no finite bound, not that the queue is off.
use super::*;
#[derive(Debug)]
pub(in crate::router) struct Limits {
    pub tcp: Option<u64>,
    udp: Option<u64>,
    keepalive: Vec<String>,
}
type Pair<'a> = (&'a str, &'a str);
struct Profile<'a> {
    flags: &'a [Pair<'a>],
    tcp: bool,
    udp: bool,
    tcp_ports: Option<&'a str>,
    udp_ports: Option<&'a str>,
    l7: Option<Vec<&'a str>>,
}
fn list(s: &str) -> Vec<&str> {
    s.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}
fn bound(v: &str, inclusive: bool) -> Option<u64> {
    if let Some(rest) = v.strip_prefix(['d', 's']) {
        return (decimal(rest)? <= 1).then_some(0);
    }
    let n = decimal(v.strip_prefix('n').unwrap_or(v))?;
    Some(if inclusive { n } else { n.saturating_sub(1) })
}
fn out_range(s: &str) -> Option<u64> {
    if s == "x" {
        return Some(0);
    }
    let (lo, hi) = s.split_once(['-', '<'])?;
    if !lo.is_empty() {
        decimal(lo.strip_prefix(['n', 'a', 'd', 's', 'p'])?)?;
    }
    let inclusive = s.contains('-');
    if hi.starts_with('n') || !inclusive && hi.starts_with(['s', 'd']) {
        bound(hi, inclusive)
    } else {
        None
    }
}
fn last<'a>(flags: &[Pair<'a>], name: &str) -> Option<&'a str> {
    flags
        .iter()
        .rev()
        .find_map(|&(k, v)| (k == name).then_some(v))
}
impl<'a> Profile<'a> {
    fn new(flags: &'a [Pair<'a>]) -> Self {
        let tcp_ports = last(flags, "--filter-tcp");
        let udp_ports = last(flags, "--filter-udp");
        let any = tcp_ports.is_some()
            || udp_ports.is_some()
            || flags
                .iter()
                .any(|&(k, _)| matches!(k, "--filter-icmp" | "--filter-ipp"));
        Self {
            flags,
            tcp: !any || tcp_ports.is_some(),
            udp: !any || udp_ports.is_some(),
            tcp_ports,
            udp_ports,
            l7: last(flags, "--filter-l7").map(list),
        }
    }
    fn get(&self, key: &str) -> Option<&str> {
        last(self.flags, key)
    }
    fn on(&self, key: &str) -> bool {
        self.get(key).is_some_and(|v| v != "0")
    }
    fn raise(&self, n: &mut Limits, cut: Option<u64>) {
        let increase = |old: Option<u64>| old.zip(cut).map(|(a, b)| a.max(b));
        if self.tcp {
            n.tcp = increase(n.tcp);
        }
        if self.udp {
            n.udp = increase(n.udp);
        }
    }
    fn keepalive(&self, n: &mut Limits) {
        if !self.tcp
            || self
                .l7
                .as_ref()
                .is_some_and(|v| !v.contains(&"http") && !v.contains(&"unknown"))
        {
            return;
        }
        let Some(ports) = self.tcp_ports else {
            n.tcp = None;
            return;
        };
        for entry in list(ports) {
            if entry == "443" {
                continue;
            }
            if crate::files::normalize_port(entry).is_none() {
                n.tcp = None;
                return;
            }
            if !n.keepalive.iter().any(|s| s == entry) {
                n.keepalive.push(entry.into());
            }
        }
    }
    fn first(&self, n: &mut Limits) {
        let cutoff = |key: &str| {
            if self.on("--ctrack-disable") {
                None
            } else {
                bound(self.get(key)?, false)
            }
        };
        if self
            .get("--dpi-desync")
            .is_some_and(|v| !matches!(v, "" | "none"))
        {
            let limit = cutoff("--dpi-desync-cutoff");
            if self.on("--dpi-desync-any-protocol") || limit.is_some() {
                self.raise(n, limit);
            } else {
                self.raise(
                    n,
                    Some(
                        self.get("--dpi-desync-start")
                            .and_then(|s| bound(s, true))
                            .unwrap_or(0),
                    ),
                );
                let quic = self
                    .l7
                    .as_ref()
                    .is_some_and(|l| !l.is_empty() && l.iter().all(|&v| v == "quic"));
                if self.udp && !quic && self.udp_ports != Some("443") {
                    n.udp = None;
                }
                self.keepalive(n);
            }
        }
        if [
            "--hostcase",
            "--hostspell",
            "--hostnospace",
            "--domcase",
            "--methodeol",
        ]
        .iter()
        .any(|k| self.get(k).is_some())
        {
            self.keepalive(n);
        }
        if self.get("--dup").and_then(decimal).is_some_and(|v| v > 0) {
            self.raise(n, cutoff("--dup-cutoff"));
        }
        if self.flags.iter().any(|&(k, _)| {
            k.starts_with("--orig-") && !matches!(k, "--orig-mod-start" | "--orig-mod-cutoff")
        }) {
            self.raise(n, cutoff("--orig-mod-cutoff"));
        }
        if self.get("--wssize").is_some() {
            self.raise(n, cutoff("--wssize-cutoff"));
        }
    }
    fn second(&self, n: &mut Limits) {
        if self.get("--import").is_some()
            || self.get("--template").is_some()
            || self.on("--ctrack-disable")
        {
            n.tcp = None;
            n.udp = None;
            return;
        }
        let mut payload = vec!["all"];
        let mut limit = None;
        for &(k, v) in self.flags {
            match k {
                "--payload" => payload = list(v),
                "--out-range" => limit = out_range(v),
                "--lua-desync" if limit.is_some() => self.raise(n, limit),
                "--lua-desync"
                    if !payload.is_empty()
                        && payload.iter().all(|&p| {
                            matches!(p, "tls_client_hello" | "quic_initial" | "http_req")
                        }) =>
                {
                    if payload.contains(&"http_req") {
                        self.keepalive(n)
                    }
                }
                "--lua-desync" => self.raise(n, None),
                _ => {}
            }
        }
    }
}
pub(in crate::router) fn limits(provider: &str, strategy: &str) -> Limits {
    let second = provider == "zapret2";
    let (tcp, udp) = if second { (20, 5) } else { (9, 9) };
    let mut need = Limits {
        tcp: Some(tcp),
        udp: Some(udp),
        keepalive: vec![],
    };
    let mut flags = vec![];
    let mut words = strategy
        .split_ascii_whitespace()
        .chain(["--new"])
        .peekable();
    while let Some(item) = words.next() {
        if item == "--new" {
            let p = Profile::new(&flags);
            if p.get("--skip").is_none() {
                if second {
                    p.second(&mut need)
                } else {
                    p.first(&mut need)
                }
            }
            flags.clear();
        } else if item.starts_with("--") {
            let pair = item.split_once('=').unwrap_or_else(|| {
                (
                    item,
                    words
                        .next_if(|v| !v.starts_with("--") && !v.starts_with('<'))
                        .unwrap_or(""),
                )
            });
            flags.push(pair);
        }
    }
    if need.tcp.is_none() {
        need.keepalive.clear();
    }
    need
}
pub(in crate::router) fn annotate(data: &mut Value) {
    if !yes(data["settings"].s("nfqws_first_packets").trim()) {
        return;
    }
    for s in array(&mut data["sections"]) {
        let action = s.s("action");
        let key = match action.as_str() {
            "zapret" => "nfqws_opt",
            "zapret2" => "nfqws2_opt",
            _ => continue,
        };
        let opts = validation::normalize(&s.s(key), &s["__inputs"].s("default_strategy"));
        let l = limits(&action, &opts);
        let show = |n: Option<u64>| n.map_or_else(|| "all".into(), |v| v.to_string());
        let info = &mut s["__inputs"];
        set(
            info,
            "limit_description",
            format!(
                "tcp={};udp={};keepalive={}",
                show(l.tcp),
                show(l.udp),
                l.keepalive.join(",")
            ),
        );
        info["limits"] = json!({"tcp":l.tcp,"udp":l.udp,"keepalive_tcp_ports":l.keepalive});
        remove(info, "default_strategy");
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packet_limit_cases() {
        for (label,provider,options,tcp,udp,ports) in [
           ("no filter, HTTP may be on any port","zapret","--dpi-desync=fake,split2",None,None,&[][..]),
("TLS only","zapret","--filter-tcp=443 --dpi-desync=fake",Some(9),Some(9),&[][..]),
("separate value form","zapret","--filter-tcp 443 --dpi-desync fake --dpi-desync-cutoff n15",Some(14),Some(9),&[][..]),
("cutoff above the base","zapret","--filter-tcp=443 --dpi-desync=fake --dpi-desync-cutoff=n30",Some(29),Some(9),&[][..]),
("cutoff below the base keeps the base","zapret","--filter-tcp=443 --dpi-desync=fake --dpi-desync-cutoff=n2",Some(9),Some(9),&[][..]),
("bare cutoff number is packets","zapret","--filter-tcp=443 --dpi-desync=fake --dpi-desync-cutoff=12",Some(11),Some(9),&[][..]),
("any protocol without cutoff","zapret","--filter-tcp=443 --dpi-desync=fake --dpi-desync-any-protocol",None,Some(9),&[][..]),
("any protocol with d cutoff","zapret","--filter-tcp=443 --dpi-desync=fake --dpi-desync-any-protocol=1 --dpi-desync-cutoff=d4",None,Some(9),&[][..]),
("any protocol with n cutoff","zapret","--filter-udp=50000-50100 --dpi-desync=fake --dpi-desync-any-protocol --dpi-desync-cutoff=n3",Some(9),Some(9),&[][..]),
("conntrack off: no cutoff applies","zapret","--filter-tcp=443 --ctrack-disable --dpi-desync=fake --dpi-desync-any-protocol --dpi-desync-cutoff=n3",None,Some(9),&[][..]),
("UDP other than QUIC repeats handshakes","zapret","--filter-udp=50000-50100 --dpi-desync=fake",Some(9),None,&[][..]),
("QUIC by L7 filter","zapret","--filter-udp=443,8443 --filter-l7=quic --dpi-desync=fake",Some(9),Some(9),&[][..]),
("dup without cutoff: every packet","zapret","--filter-tcp=443 --dpi-desync=fake --dup=2",None,Some(9),&[][..]),
("dup with cutoff","zapret","--filter-tcp=443 --dpi-desync=fake --dup=2 --dup-cutoff=n12",Some(11),Some(9),&[][..]),
("orig ttl without cutoff","zapret","--filter-tcp=443 --orig-ttl=5",None,Some(9),&[][..]),
("orig ttl with cutoff","zapret","--filter-tcp=443 --orig-ttl=5 --orig-mod-cutoff=n4",Some(9),Some(9),&[][..]),
("wssize without cutoff","zapret","--filter-tcp=443 --wssize=1:6",None,Some(9),&[][..]),
("late start","zapret","--filter-tcp=443 --dpi-desync=fake --dpi-desync-start=n12",Some(12),Some(9),&[][..]),
("HTTP ports","zapret","--filter-tcp=80,443,8080-8090 --dpi-desync=fake",Some(9),Some(9),&["80","8080-8090"][..]),
("HTTP host modification","zapret","--filter-tcp=80 --hostcase",Some(9),Some(9),&["80"][..]),
("TLS L7 has no keep-alive","zapret","--filter-tcp=80,443 --filter-l7=tls --dpi-desync=fake",Some(9),Some(9),&[][..]),
("skipped profile","zapret","--skip --dpi-desync=fake --dpi-desync-any-protocol --new --filter-tcp=443 --dpi-desync=fake",Some(9),Some(9),&[][..]),
("the worst profile decides","zapret","--filter-tcp=443 --dpi-desync=fake --new --filter-tcp=5222 --dpi-desync=fake --dpi-desync-any-protocol",None,Some(9),&[][..]),
("payload all by default","zapret2","--filter-tcp=443 --lua-desync=fake",None,Some(5),&[][..]),
("out-range in packets","zapret2","--filter-tcp=443 --out-range=-n30 --lua-desync=fake",Some(30),Some(5),&[][..]),
("out-range exclusive","zapret2","--filter-tcp=443 --out-range=<n30 --lua-desync=fake",Some(29),Some(5),&[][..]),
("handshake before data","zapret2","--filter-tcp=443 --payload=empty --out-range=s1<d1 --lua-desync=pktmod:ip_ttl=1",Some(20),Some(5),&[][..]),
("out-range in data packets","zapret2","--filter-tcp=443 --out-range=-d10 --lua-desync=fake",None,Some(5),&[][..]),
("out-range none","zapret2","--filter-tcp=443 --out-range=x --lua-desync=fake",Some(20),Some(5),&[][..]),
("unknown payload","zapret2","--filter-udp=3478 --payload=stun --lua-desync=fake",Some(20),None,&[][..]),
("import","zapret2","--filter-tcp=443 --import=t --lua-desync=fake",None,None,&[][..]),
        ] {
            let actual=limits(provider,options);
            assert_eq!((actual.tcp,actual.udp),(tcp,udp),"{label}");
            assert_eq!(actual.keepalive,ports,"{label}");
        }
    }
    #[test]
    fn default_and_catalog_packet_limits() {
        let router = Router::native("/usr/lib/prokop");
        let catalog = autotune::catalog::Catalog::load(&router).unwrap();
        let defaults = &catalog.constants;
        let base = defaults.s("ZAPRET_DEFAULT_NFQWS_OPT");
        for (provider, raw, tcp, udp) in [
            ("zapret", base.clone(), 9, 9),
            ("zapret2", defaults.s("ZAPRET2_DEFAULT_NFQWS2_OPT"), 20, 5),
        ] {
            let bound = limits(provider, &raw);
            assert_eq!((bound.tcp, bound.udp), (Some(tcp), Some(udp)));
            assert_eq!(bound.keepalive, ["80"]);
        }
        for entry in catalog.entries {
            let opt = entry.s("nfqws_opt");
            if opt.is_empty() {
                continue;
            }
            let provider = entry.opt("provider", "zapret");
            let bound = limits(&provider, &opt);
            assert!(
                bound.tcp.is_some() && bound.udp.is_some(),
                "{}",
                entry.s("id")
            );
            if provider == "zapret" && entry["protocol"] == "tcp" {
                let raw = autotune::strategy::splice(&base, &opt);
                assert!(raw["opt"].is_string());
                assert_eq!(limits(&provider, &raw.s("opt")).tcp, bound.tcp);
            }
        }
    }

    #[test]
    fn packet_bound_is_conservative_across_profiles() {
        let l = limits(
            "zapret",
            "--filter-tcp=80,443 --dpi-desync=fake --new --filter-udp=53 --dpi-desync=split",
        );
        assert_eq!(l.tcp, Some(9));
        assert_eq!(l.udp, None);
        assert_eq!(l.keepalive, ["80"]);
        let l=limits("zapret2","--out-range=n1<n29 --lua-desync=fake --new --filter-tcp=443 --payload=tls_client_hello --lua-desync=split");
        assert_eq!((l.tcp, l.udp), (Some(28), Some(28)));
        let l = limits("zapret2", "--template=unresolved");
        assert_eq!((l.tcp, l.udp), (None, None));
    }
}
