mod generation;
mod import;
mod job;
mod transaction;
mod transfer;
use super::*;
use generation::{signature, Store};
use generator::sets::extension;
pub(in crate::router) use job::running;
use transfer::{Remote, Source};

fn refs(s: &Value, key: &str) -> Vec<String> {
    if s[key].is_array() {
        return s.list(key).into_iter().filter(|s| !s.is_empty()).collect();
    }
    s.s(key)
        .split_ascii_whitespace()
        .map(str::to_owned)
        .collect()
}
pub(super) fn action(router: &Router, mode: &str, args: &[&str]) -> Result<u8> {
    let a = |i| arg(args, i);
    let store = || Store::open(signature(router)?);
    match mode {
        "builtin-subnet-urls" => {
            for url in Remote::new(router)?.builtin(a(0)) {
                println!("{url}");
            }
        }
        "safe-remote-source-identity" => println!("{}", transfer::identity(a(0), a(1))),
        "jsdelivr-fallback-url" | "github-raw-fallback-url" => println!(
            "{}",
            Remote::new(router)?
                .sources
                .list_fallback(a(0), mode == "jsdelivr-fallback-url")
                .unwrap_or_default()
        ),
        "validate-list-download" => require(generation::valid(Path::new(a(0)), a(1)))?,
        "list-cache-capacity" => require(generation::capacity(
            decimal(a(0)).ok_or_else(failed)?,
            false,
        ))?,
        "list-cache-valid" => require(store()?.flash_valid())?,
        "runtime-list-cache-active" => require(store()?.runtime_active())?,
        "invalidate-list-cache" => Store::open(String::new())?.invalidate()?,
        "commit-runtime-list-generation" => {
            store()?.commit(&generation::rulesets(), &[])?;
        }
        "restore-list-cache" => {
            store()?.restore(false)?;
        }
        "apply-list-cache" => import::apply_cache(router, &store()?)?,
        "persist-list-cache" => store()?.persist(None, decimal(a(0)).unwrap_or_default())?,
        "download-list-file" => {
            require(Remote::new(router)?.download(a(0), Path::new(a(1)), a(2)))?
        }
        "list-dns-probe" => require(Remote::new(router)?.probe(a(0)))?,
        "list-update-status" => job::status(router),
        "stop-list-update" => job::stop(router),
        "list-update-async" => job::launch(router)?,
        "finish-list-update-fixture" => {
            let applied = a(1) == "1";
            return transaction::finish(
                router,
                None,
                number(a(0)) == 0,
                applied,
                args.get(2).map_or(applied, |v| *v == "1"),
            );
        }
        _ => return transaction::run(router, mode),
    }
    Ok(0)
}
