//! Build a full candidate, including the bootstrap forms used on first
//! start. A generation owns its input snapshot and stages its side files.
mod auxiliary;
mod base;
mod compat;
mod country;
pub(super) mod dns;
mod groups;
mod nodes;
mod proxies;
mod routes;
pub(super) mod sets;
pub(super) mod subscriptions;

use super::*;
use compat::Version;
pub(super) use compat::{fragment_delay, sni_valid, spoof_method};
pub(super) use nodes::privacy_node;
use std::collections::{HashMap, HashSet};

const TPROXY: [&str; 2] = ["tproxy-in", "tproxy6-in"];

struct Generator<'a> {
    settings: &'a Value,
    overrides: &'a [Value],
    cfg: Value,
    version: Version,
    address: &'a str,
    cache_dir: PathBuf,
    old_cache: PathBuf,
    rulesets: PathBuf,
    taken: HashSet<String>,
    next: HashMap<String, u32>,
    dpi: HashMap<String, Value>,
    priority_probes: Vec<(String, String, i64)>,
    node_probes: Vec<(String, String, i64)>,
    providers: bool,
    seed: std::cell::OnceCell<String>,
    fixture: bool,
    country: country::Lookup,
}

pub(super) fn supports_providers(version: &str) -> bool {
    Version::new(version, "")
        .extended
        .is_some_and(|v| v >= [2, 7, 3])
}

pub(super) fn download(settings: &Value, kind: &str) -> String {
    if !settings.on(&format!("download_{kind}_via_proxy")) {
        return String::new();
    }
    let name = settings.s(&format!("download_{kind}_via_proxy_section"));
    if name.is_empty() {
        settings.s("download_lists_via_proxy_section")
    } else {
        name
    }
}

pub(super) fn subscriptions_targets(sections: &[Value]) -> Vec<String> {
    let mut names = Vec::new();
    for s in sections {
        for source in s["__inputs"].items("sources") {
            let target = source.s("download_section");
            if !target.is_empty() && target != s[".name"] && !names.contains(&target) {
                names.push(target)
            }
        }
    }
    names
}

fn effective_sections(input: &mut Value, deferred: &HashSet<&str>) {
    array(&mut input["sections"]).retain_mut(|s| {
        s["__inputs"]["app_check"] = probe::profile(s, true).unwrap_or_default();
        if !deferred.contains(s.s(".name").as_str()) {
            return true;
        }
        if !connection(&s.s("action")) || !s.on("kill_switch") {
            return false;
        }
        s["action"] = "block".into();
        remove(s, "mixed_proxy_enabled");
        true
    });
}

pub(super) fn run(router: &Router, args: &[&str]) -> Result<u8> {
    let mode = arg(args, 0);
    let fixture = mode.ends_with("-fixture");
    let boot = match mode.trim_end_matches("-fixture") {
        "generate-list-bootstrap-config" => true,
        "generate-config" => false,
        _ => return auxiliary::run(args),
    };
    let input = if fixture { arg(args, 1) } else { "" };
    let args = args.get(1 + usize::from(fixture)..).unwrap_or_default();
    let path = arg(args, 0);
    if path.is_empty() {
        return Err(invalid("missing configuration path"));
    }
    let address = arg(args, 1);
    let deferred = arg(args, 4)
        .split_ascii_whitespace()
        .collect::<HashSet<_>>();
    let version = Version::new(arg(args, 5), arg(args, 3));
    let scratch = arg(args, 6);
    let stage = arg(args, 7);
    if boot && scratch.is_empty() {
        return Err(invalid("list bootstrap scratch directory is not set"));
    }
    if boot && !matches!(stage, "" | "subscriptions") {
        return Err(invalid("unknown list bootstrap stage"));
    }
    let mut snapshot = router.data("settings", json!({"fixture":input}))?;
    validation::policies(&snapshot).map_err(invalid)?;
    let targets = strings(&snapshot["targets"]);
    effective_sections(&mut snapshot, &deferred);
    let mut rules = snapshot["sections"].take();
    let sections = array(&mut rules);
    let settings = &snapshot["settings"];
    if boot && download(settings, "lists").is_empty() {
        return Err(invalid("lists are not downloaded through a proxy"));
    }
    if !boot && sections.is_empty() && deferred.is_empty() {
        return Err(invalid("no enabled sections"));
    }
    let sources = if boot {
        vec![]
    } else {
        routes::dns_sources(sections)
    };
    let cfg = base::base(
        settings,
        address,
        yes(arg(args, 2)),
        !sources.is_empty(),
        version.modern,
        if boot { &[] } else { sections },
    )?;
    let state = env_or("PROKOP_RUNTIME_STATE_DIR", "/var/run/prokop");
    let cache_dir = if boot {
        Path::new(scratch).join("section-cache")
    } else {
        format!("{path}.section-cache").into()
    };
    let old_cache = if boot || fixture {
        cache_dir.clone()
    } else {
        env_or(
            "PROKOP_SECTION_CACHE_DIR",
            &format!("{state}/section-cache"),
        )
        .into()
    };
    let rulesets = if boot {
        Path::new(scratch).join("rulesets")
    } else if fixture {
        format!("{path}.rulesets").into()
    } else {
        env_or(
            "TMP_RULESET_FOLDER",
            &format!(
                "{}/rulesets",
                env_or("TMP_SING_BOX_FOLDER", "/tmp/sing-box")
            ),
        )
        .into()
    };
    let providers =
        !boot && hot_update(settings) && version.extended.is_some_and(|v| v >= [2, 7, 3]);
    let mut g = Generator {
        settings,
        cfg,
        version,
        address,
        cache_dir,
        old_cache,
        rulesets,
        overrides: snapshot.items("overrides"),
        taken: RESERVED.iter().copied().map(str::to_owned).collect(),
        next: HashMap::new(),
        dpi: HashMap::new(),
        node_probes: vec![],
        priority_probes: vec![],
        providers,
        seed: std::cell::OnceCell::new(),
        fixture,
        country: country::Lookup::default(),
    };
    if !sources.is_empty() {
        g.source_dns_start(&sources);
    }
    g.reserve(sections);
    for section in sections.iter() {
        g.outbound(section, sections)?;
    }
    if boot {
        g.bootstrap(stage, &targets, &deferred)?;
    } else {
        g.check_privacy(sections)?;
        g.direct_proxy()?;
        g.routes(sections, &sources)?;
        g.proxies(sections)?;
    }
    drop(rules);
    g.version.finish(&mut g.cfg)?;
    if g.version.modern {
        base::http_clients(&mut g.cfg);
    }
    strip_internal(&mut g.cfg);
    let offline = !boot && !fixture && !g.country.used();
    let cfg = g.cfg;
    drop(snapshot);
    private_json(path, &cfg).map_err(|_| Failure(1, format!("failed to write {path}")))?;
    if offline {
        let _ = fs::write(format!("{path}.offline"), "");
    }
    Ok(0)
}

impl Generator<'_> {
    fn unique(&mut self, base: &str) -> String {
        let base = if base.is_empty() { "server" } else { base };
        if self.taken.insert(base.into()) {
            return base.into();
        }
        let n = self.next.entry(base.to_owned()).or_insert(1);
        while *n < 100000 {
            let candidate = format!("{base}-{n}");
            *n += 1;
            if self.taken.insert(candidate.clone()) {
                return candidate;
            }
        }
        format!("{base}-overflow")
    }
    fn push(&mut self, key: &str, entry: Value) {
        array(&mut self.cfg[key]).push(entry);
    }
    fn route(&mut self, rule: Value) {
        array(&mut self.cfg["route"]["rules"]).push(rule);
    }
    fn dns_rule(&mut self, rule: Value) {
        array(&mut self.cfg["dns"]["rules"]).push(rule);
    }
}
