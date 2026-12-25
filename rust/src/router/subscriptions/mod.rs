//! Subscription refresh is one operation. The same snapshot determines
//! source identity, download path and cache eligibility. Cross-check it
//! with a fresh UCI read just before publishing a network response.
mod bootstrap;
mod download;
mod metadata;
pub(super) mod parser;
mod pause;
mod storage;
mod update;
use super::*;
use crate::subscription::valid;
use metadata::Metadata;
pub(super) use pause::pauses;
use std::cell::OnceCell;
use storage::{nonempty, safe, source_id, Keep, Paths, Profile};

pub(super) fn current_metadata(section: &str, outbound: bool) -> Value {
    let dirs = Paths::new();
    let _ = dirs.ensure();
    if !safe(section) {
        return if outbound {
            json!({"names":{},"countries":{}})
        } else {
            json!({})
        };
    }
    let path = storage::file(
        if outbound {
            &dirs.outbound
        } else {
            &dirs.metadata
        },
        section,
        "json",
    );
    Metadata::load(&dirs.sections, "", section).project(&path, outbound)
}

pub(super) fn runtime_format() -> u32 {
    number_env("PROKOP_RUNTIME_CACHE_FORMAT", 11)
        .try_into()
        .unwrap_or(11)
}

pub(super) fn persistent_format() -> String {
    env_or("PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_FORMAT", "10")
}

const MODULE: &str = "subscription/cache";
const STATE: &str = "service/state";

fn as_status(ok: bool) -> u8 {
    u8::from(!ok)
}
pub(super) fn subscription(section: &Value) -> bool {
    section.flag("enabled", true)
        && connection(&section.s("action"))
        && !sources(section).is_empty()
}
fn manual(section: &Value) -> bool {
    ["urls", "interfaces", "jsons"]
        .iter()
        .any(|key| section["__inputs"].number(key, 0) > 0)
}
fn sources(section: &Value) -> &[Value] {
    section["__inputs"].items("sources")
}
fn read_config(router: &Router, fixture: &str) -> Result<Value> {
    router.data("subscriptions", json!({"fixture":fixture}))
}

struct Session<'a> {
    router: &'a Router,
    dirs: Paths,
    config: Value,
    targets: Vec<String>,
    client: download::Client,
    scheduled: bool,
    manual: bool,
    list_proxy_only: bool,
}
impl<'a> Session<'a> {
    fn new(router: &'a Router, dirs: Paths, fixture: &str) -> Result<Self> {
        let config = read_config(router, fixture)?;
        let targets = generator::subscriptions_targets(config.items("sections"));
        let client = download::Client::new(&config);
        Ok(Self {
            router,
            dirs,
            config,
            targets,
            client,
            scheduled: false,
            manual: false,
            list_proxy_only: false,
        })
    }
    fn sections(&self) -> &[Value] {
        self.config.items("sections")
    }
    fn find(&self, name: &str) -> &Value {
        self.sections()
            .iter()
            .find(|s| s[".name"] == name)
            .unwrap_or(&Value::Null)
    }
    fn state(&self, args: &[&str]) -> bool {
        self.router.check(STATE, args)
    }
    fn running(&self) -> bool {
        self.state(&["sing-box-service-running"])
    }
    fn maintenance(&self, mode: &str, args: &[&str]) -> Result<u8> {
        let keep = Keep::new(self.sections());
        let path = Path::new(arg(args, 0));
        match mode {
            "maintenance-plan" => keep.print(self.sections(), path),
            "runtime-cache-needs-rebuild" => {
                return Ok(as_status(Keep::missing(self.sections(), path)))
            }
            "prepared-runtime-cache-should-skip" => {
                return Ok(as_status(
                    arg(args, 1) == "runtime"
                        && arg(args, 2) == "1"
                        && !Keep::missing(self.sections(), path),
                ))
            }
            "stale-cache-delete-paths" => {
                let dirs: Vec<_> = args.iter().take(6).map(Path::new).collect();
                for file in input().split('\n').filter(|s| !s.is_empty()) {
                    if keep.stale(&dirs, Path::new(file)) {
                        println!("{file}");
                    }
                }
            }
            "section-current-usable-cache" => {
                return Ok(as_status(self.current(
                    self.find(arg(args, 0)),
                    Path::new(arg(args, 1)),
                    Path::new(arg(args, 2)),
                    arg(args, 3),
                )))
            }
            _ => return Err(invalid("invalid subscription maintenance mode")),
        }
        Ok(0)
    }
}

pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let dirs = Paths::new();
    let (raw, params) = args.split_first().ok_or_else(failed)?;
    let mode = raw.trim_end_matches("-fixture");
    let a = |i| arg(params, i);
    let contains = || a(0).split_ascii_whitespace().any(|s| s == a(1));
    match mode {
        "file-first-line" => println!(
            "{}",
            fs::read_to_string(a(0))?
                .split('\n')
                .next()
                .unwrap_or_default()
        ),
        "file-has-exact-line" => {
            return Ok(as_status(
                fs::read_to_string(a(0)).is_ok_and(|s| s.split('\n').any(|v| v == a(1))),
            ))
        }
        "state-list-contains" => return Ok(as_status(contains())),
        "append-state-list-once" => {
            let mut list = a(0).trim().to_string();
            if !a(1).is_empty() && !contains() {
                if !list.is_empty() {
                    list.push(' ');
                }
                list.push_str(a(1));
            }
            println!("{list}");
        }
        "source-id" => println!("{}", source_id(a(0), a(1).parse().unwrap_or_default())),
        "subscription-metadata-path" | "outbound-metadata-path" => {
            require(safe(a(0)))?;
            let dir = if mode.starts_with("outbound") {
                dirs.outbound
            } else {
                dirs.metadata
            };
            println!("{}", dir.join(format!("{}.json", a(0))).display());
        }
        "ensure-runtime-dirs" => dirs.ensure()?,
        "clear-runtime-cache" => dirs.clear()?,
        "ensure-runtime-cache-format" => dirs.ensure_format()?,
        "json-length"
        | "subscription-import-stats"
        | "subscription-source-summary"
        | "object-has-extra-keys"
        | "write-outbound-metadata"
        | "write-subscription-metadata"
        | "append-metadata-file"
        | "append-cached-metadata"
        | "write-source-metadata"
        | "get-outbound-metadata"
        | "empty-outbound-metadata"
        | "get-subscription-metadata" => return metadata::action(mode, params),
        "stop-deferred-bootstrap-worker"
        | "start-deferred-bootstrap-worker"
        | "deferred-bootstrap-worker"
        | "run-deferred-bootstrap" => return bootstrap::action(router, mode, a(0), dirs),
        "persist-source-cache" => {
            let (hwid, meta) = if params.len() < 6 {
                ("", a(4))
            } else {
                (a(4), a(5))
            };
            let request = storage::Identity::new(a(2), a(3), hwid, "");
            return Ok(as_status(
                dirs.persist(a(0), Path::new(a(1)), &request, &read_json(meta))
                    .is_ok(),
            ));
        }
        _ => {
            let fixture = raw.ends_with("-fixture") && mode != "download-subscription";
            let mut session = Session::new(router, dirs, if fixture { a(0) } else { "" })?;
            let client = &session.client;
            match mode {
                "maintenance-plan"
                | "runtime-cache-needs-rebuild"
                | "prepared-runtime-cache-should-skip"
                | "stale-cache-delete-paths"
                | "section-current-usable-cache" => {
                    return session
                        .maintenance(mode, params.get(usize::from(fixture)..).unwrap_or_default());
                }
                "section-is-subscription-proxy" => {
                    return Ok(as_status(subscription(session.find(a(0)))))
                }
                "user-agent-supported" => return Ok(as_status(client.supported(a(0), a(1)))),
                "user-agent-matches-config" => {
                    return Ok(as_status(client.matches(a(0), a(1), a(2))))
                }
                "write-user-agent-candidates" => {
                    let list = client.candidates(a(1), a(2), a(3));
                    replace(
                        Path::new(a(0)),
                        format!("{}\n", list.join("\n")).as_bytes(),
                        0o600,
                    )?;
                }
                "restore-persistent-source" => {
                    let (hwid, default) = if params.len() < 7 {
                        ("", a(5))
                    } else {
                        (a(5), a(6))
                    };
                    let expected = storage::Identity::new(a(3), a(4), hwid, "");
                    return Ok(as_status(client.restore(
                        a(0),
                        Path::new(a(1)),
                        Path::new(a(2)),
                        &expected,
                        default,
                    )));
                }
                "download-subscription" => {
                    let identity = storage::Identity::new(a(0), a(4), a(5), "");
                    return Ok(client.fetch(
                        &identity,
                        a(2),
                        &[],
                        Path::new(a(1)),
                        Path::new(a(3)),
                    ));
                }
                "update-section" | "update-section-through-list-bootstrap" => {
                    session.list_proxy_only = mode != "update-section";
                    return session.update_section(
                        session.find(a(0)),
                        session.list_proxy_only || a(1) == "1",
                    );
                }
                "update-source" => return session.update_one(params),
                "update-request" => {
                    session.manual = a(0) == "1";
                    session.scheduled = !session.manual;
                    session.request(a(1), a(2))?;
                }
                "prefetch-request" => {
                    session.manual = a(0) == "1";
                    session.prefetch(session.manual, a(1), a(2), Path::new(a(3)))?;
                }
                "prepare-caches" => {
                    return session.prepare(
                        field_or(params, 0, "startup"),
                        a(1) == "1",
                        a(2) == "1",
                    )
                }
                _ => return Err(invalid("Usage: subscription/cache <mode> ...")),
            }
        }
    }
    Ok(0)
}

pub(super) fn upgrade_cache() -> Result<()> {
    Paths::new().migrate_format(!compat::installed())
}
