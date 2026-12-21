//! Persistent protection is independent from Prokop's live table. Publish a
//! validated replacement before retiring any previous guard. DNS and nft
//! have different failure modes and may have different last good versions.
use super::*;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    time::Duration,
};
mod exempt;
mod policy;
pub(in crate::router) use previous::PreviousGuard;
mod previous;
mod render;
mod resolver;
mod sync;
mod watch;

const MAX_GROUPS: usize = 4;
fn root() -> PathBuf {
    env_or("KILLSWITCH_STATE_DIR", "/etc/prokop/killswitch").into()
}
fn cache_dir() -> PathBuf {
    env_or("KILLSWITCH_CACHE_DIR", "/tmp/prokop-killswitch").into()
}
fn standby_port() -> String {
    env_or("KILLSWITCH_STANDBY_PORT", "18054")
}
fn exempt_port(i: usize) -> u32 {
    num(&env_or("KILLSWITCH_EXEMPT_PORT", "18055"))
        .unwrap_or(18055)
        .saturating_add(i as u32)
}
fn probe_name(i: usize, sig: &str) -> String {
    format!("g{i}-{sig}.exempt.prokop.invalid")
}
fn ks_log(level: &str, why: &str) {
    log(level, &format!("Kill-switch: {why}"));
}
fn table(name: &str) -> bool {
    quiet("nft", &["list", "table", "inet", name])
}
fn drop_table(name: &str) -> bool {
    !table(name) || quiet("nft", &["delete", "table", "inet", name])
}
fn vpn(s: &Value) -> bool {
    s.flag("enabled", true) && connection(&s.s("action"))
}
fn protected(s: &Value) -> bool {
    vpn(s) && s.on("kill_switch")
}
fn exempted(s: &Value) -> bool {
    protected(s) && s.on("kill_switch_dns_exempt")
}
fn names(sections: &[Value], test: fn(&Value) -> bool) -> Vec<String> {
    sections
        .iter()
        .filter(|s| test(s))
        .map(|s| s.s(".name"))
        .collect()
}
fn fingerprint(sections: &[Value]) -> String {
    let mut entries = vec![];
    for s in sections.iter().filter(|s| exempted(s)) {
        let mut item = json!({"name":s.s(".name")});
        let mut keys = s
            .as_object()
            .into_iter()
            .flat_map(|o| o.keys())
            .filter(|k| k.starts_with("excluded_source_ip_cidr") || *k == "conditions_text_mode")
            .collect::<Vec<_>>();
        keys.sort_unstable();
        for k in keys {
            item[k] = s[k].clone();
        }
        entries.push(item);
    }
    json_text(&Value::Array(entries))
}
fn unrouted(config: &Value, names: &[String]) -> Vec<String> {
    if !config.is_object() {
        return vec![];
    }
    let routed = config
        .items("outbounds")
        .iter()
        .map(|o| o.s("tag"))
        .chain(
            config["route"]
                .items("rules")
                .iter()
                .map(|r| r.s("outbound")),
        )
        .collect::<HashSet<_>>();
    names
        .iter()
        .filter(|name| !routed.contains(&out_tag(name)))
        .cloned()
        .collect()
}
fn discard(path: impl AsRef<Path>) -> bool {
    fs::remove_file(path).map_or_else(|e| e.kind() == io::ErrorKind::NotFound, |()| true)
}
fn save(path: &Path, data: &str) -> bool {
    if fs::read_to_string(path).is_ok_and(|s| s == data) {
        return true;
    }
    ensure_parent(path).is_ok() && flush_as(path, data.as_bytes(), 0o600, true).is_ok()
}
fn atomic(path: &Path, data: &str) -> bool {
    fs::read_to_string(path).is_ok_and(|s| s == data)
        || replace(path, data.as_bytes(), 0o600).is_ok()
}
fn service_status() -> bool {
    let data: Value = serde_json::from_str(&output(
        "ubus",
        &[
            "call",
            "service",
            "list",
            &json_text(&json!({"name":"prokop-killswitch"})),
        ],
    ))
    .unwrap_or_default();
    data["prokop-killswitch"]["instances"]
        .as_object()
        .is_some_and(|o| o.values().any(|i| i.on("running")))
}
fn service(actions: &[&str]) -> bool {
    let init = env_or("PROKOP_KILLSWITCH_INIT", "/etc/init.d/prokop-killswitch");
    let mut ok = true;
    if exists(&init) {
        for action in actions {
            ok &= quiet(&init, &[action]);
        }
    }
    ok
}
fn object(mut value: Value) -> Value {
    if !value.is_object() {
        value = json!({});
    }
    value
}
fn interval(key: &str, default: u64) -> u64 {
    decimal(&env_or(&format!("PROKOP_KILLSWITCH_{key}"), "")).unwrap_or(default)
}
fn valid_hash(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

struct Switch<'a> {
    router: &'a Router,
    table: String,
    live: String,
    policy: PathBuf,
    include: PathBuf,
    state: PathBuf,
    times: PathBuf,
    blocked: PathBuf,
    standby: PathBuf,
    servers: PathBuf,
    exempt: PathBuf,
    reload: String,
}
impl<'a> Switch<'a> {
    fn new(router: &'a Router) -> Self {
        let dir = root();
        Self {
            router,
            table: env_or("KILLSWITCH_NFT_TABLE", "ProkopKillswitch"),
            live: env_or("NFT_TABLE_NAME", "ProkopTable"),
            policy: env_or(
                "KILLSWITCH_NFT_POLICY",
                &dir.join("policy.nft").to_string_lossy(),
            )
            .into(),
            include: env_or(
                "KILLSWITCH_NFT_INCLUDE",
                "/usr/share/nftables.d/ruleset-post/90-prokop-killswitch.nft",
            )
            .into(),
            state: dir.join("state.json"),
            times: state_dir().join("killswitch-state.json"),
            blocked: dir.join("dns-blocked.servers"),
            standby: cache_dir().join("standby-blocked.servers"),
            servers: dir.join("dnsmasq.servers"),
            exempt: dir.join("dns-exempt.json"),
            reload: env_or("PROKOP_RELOAD_LOCK_DIR", "/var/run/prokop.reload.lock"),
        }
    }
    fn saved(&self) -> bool {
        fs::metadata(&self.policy).is_ok_and(|s| s.is_file() && s.len() > 0)
    }
    fn state(&self) -> Value {
        let mut state = object(read_json(&self.state));
        let times = read_json(&self.times);
        for key in TIMES {
            if !times[key].is_null() {
                state[key] = times[key].clone();
            }
        }
        state
    }
    fn store(&self, state: &mut Value) -> bool {
        state["format"] = 2.into();
        let mut times = json!({});
        for key in TIMES {
            times[key] = state[key].clone();
        }
        let _ = private_json(&self.times, &times);
        let mut saved = read_json(&self.state);
        if saved.is_object() {
            for key in TIMES {
                saved[key] = state[key].clone();
            }
            if &saved == state {
                return true;
            }
        }
        let Ok(mut body) = serde_json::to_string_pretty(state) else {
            return false;
        };
        body.push('\n');
        save(&self.state, &body)
    }
    fn error(&self, message: &str, code: &str, mut props: Value) -> u8 {
        let mut state = self.state();
        state["last_error"] = message.into();
        props["code"] = code.into();
        state["last_error_code"] = props;
        state["last_error_at"] = now().as_secs().into();
        self.store(&mut state);
        ks_log("error", message);
        1
    }
    fn sections(&self) -> Result<Vec<Value>> {
        Ok(self.router.cursor()?.rows(&uci::package(), Some("section")))
    }
    fn dns_status(&self) -> Value {
        object(self.router.query("dns/apply", &["killswitch-status"], || {
            dns::switch_status(self.router)
        }))
    }
    fn refresh(&self, legacy: bool) -> bool {
        let args: &[&str] = if legacy {
            &["killswitch-refresh", "release-legacy"]
        } else {
            &["killswitch-refresh"]
        };
        self.router.check("dns/apply", args)
    }
    fn status(&self) -> Result<()> {
        let configured = names(&self.sections()?, protected);
        let live = table(&self.live);
        let table = table(&self.table);
        let config = if live {
            read_json(
                self.router
                    .settings()?
                    .opt("config_path", "/etc/sing-box/config.json"),
            )
        } else {
            Value::Null
        };
        let loader = env_or(
            "KILLSWITCH_NFT_LOADER",
            "/usr/share/nftables.d/ruleset-post/90-prokop-killswitch-loader.nft",
        );
        let chain = if table {
            self.chain().unwrap_or_default()
        } else {
            String::new()
        };
        let status = json!({
            "configured":configured,"active":table,"persistent":self.saved()&&exists(loader),"prokop_running":live,
            "unrouted":unrouted(&config,&configured),"pending":!configured.is_empty()&&!table,
            "counters":if table{self.counters()}else{json!({})},"dns":self.dns_status(),
            "dns_standby":watch::standby(&chain),"dns_exempt":!watch::tag(&chain).is_empty(),
            "service_running":service_status(),"legacy":self.legacy_status(),"state":self.state()
        });
        println!("{}", json_text(&status));
        Ok(())
    }
}
const TIMES: [&str; 3] = ["updated_at", "reason", "last_error_at"];

pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let ks = Switch::new(router);
    let reason = arg(args, 1);
    match arg(args,0){
        "sync"|"disable"|"release"|"follow-stopped-config"|"postinst"=>return ks.operation(args),
        "status"=>ks.status()?,
        "render-dns-fixture"=>return render::fixture(args),
        "armed"=>require(ks.saved())?,
        "boot-refresh"=>if ks.saved(){ require(ks.refresh(false))?; },
        "service-plan"=>if ks.saved(){
            let dir=cache_dir();
            let primary=dir.join("standby.conf");
            ks.standby(&primary)?;
            let procd=reason=="procd";
            resolver::instance(&primary,procd)?;
            ks.write_groups(dir,procd)?;
        },
        "standby-config"=>ks.standby(Path::new(reason))?,
        "exempt-configs"=>ks.write_groups(if reason.is_empty(){cache_dir()}else{reason.into()},false)?,
        "dns-redirect"=>if ks.chain().is_some(){require(ks.redirect(reason=="on",None))?;},
        "watch"=>ks.watch()?,
        _=>return Err(Failure(1,"Usage: killswitch/runtime <sync|disable|release|follow-stopped-config|postinst|status|armed|standby-config|exempt-configs|dns-redirect|watch>".into()))
    }
    Ok(0)
}
