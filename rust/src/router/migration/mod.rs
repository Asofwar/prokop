//! Versioned UCI migrations, shared by upgrades, Podkop import, and
//! restore. No cache entry is removed for a rule before its commit.
mod connections;
mod mirrors;
mod model;
mod podkop;
mod steps;
use super::*;
pub(super) use model::Model;
pub(super) use steps::version;
pub(super) const IDS: &[&str] = &[
    "interface_sections",
    "enable_component_checks",
    "http_connection_urls",
    "flintnet_urltest_default",
    "retired_secondary_rulesets",
    "retired_secondary_rulesets_v2",
    "secondary_rulesets_mirror_v1",
    "own_dependency_mirror_v1",
    "clash_api_secret_v1",
    "urltest_section_names_v1",
    "vpn_guard_kill_switch_v1",
    "output_network_interface_switch_v1",
    "update_interval_minimum_v1",
    "subscription_ignored_options_v1",
    "prokop_state_paths_v1",
    "fork_mirror_opt_in_v1",
    "client_dns_intercept_off_v1",
    "subscription_max_nodes_v1",
];

fn commit(cursor: &mut uci::Cursor) -> Result<()> {
    require(cursor.check(json!(["commit", uci::package()]))?)?;
    internal_change();
    Ok(())
}
fn write(cursor: &mut uci::Cursor, operations: &[Value]) -> Result<()> {
    let package = uci::package();
    let mut names = std::collections::HashMap::<String, String>::new();
    for op in operations {
        let section = op.s("section");
        let name = names.get(&section).unwrap_or(&section);
        let row = format!("{package}.{name}");
        let path = format!("{row}.{}", op.s("option"));
        require(match op.s("op").as_str() {
            "create" => {
                let real = text(&cursor.ask(json!(["add", package, op["type"]]))?);
                require(!real.is_empty())?;
                names.insert(section, real);
                true
            }
            "set" => cursor.set(&path, op["value"].clone())?,
            "delete" => cursor.delete(&path)?,
            "add_list" | "set_list" => cursor.set(&path, op["values"].clone())?,
            "set_type" => cursor.check(json!(["set_section", row, op["type"]]))?,
            "rename" => cursor.check(json!(["rename", row, op["name"]]))?,
            _ => false,
        })?
    }
    commit(cursor)
}
fn cleanup(paths: &[String]) {
    // Only the suffix generated for a numbered subscription is a glob.
    // Never let a UCI name or a directory name become shell syntax.
    for path in paths {
        if let Some((prefix, suffix)) = path.rsplit_once("-subscription-*") {
            let base = PathBuf::from(format!("{prefix}-subscription-"));
            for entry in children_with_prefix(&base, "") {
                if entry
                    .file_name()
                    .is_some_and(|s| s.to_string_lossy().ends_with(suffix))
                {
                    remove_file(entry)
                }
            }
        } else {
            remove_file(path)
        }
    }
}
fn notice(n: &Value) -> String {
    let rule = n.s("section");
    let items = n.list("values").join(", ");
    let from = n.s("from");
    match n.s("code").as_str(){
        "retired_rule_sets"=>{
            let replacements=n.list("replacements").join(", ");
            let message=if replacements.is_empty(){"no built-in rule set replaces them".to_string()}else{format!("the built-in rule sets {replacements} cover the same services and can be added in the rule editor")};
            format!("rule '{rule}': removed the retired b4geoip rule sets {items} (no longer published); {message}")
        }
        "subscription_options_removed"=>format!("rule '{rule}': removed the subscription options {items}, which this version does not use (HWID is generated from the router, nodes of URLTest groups and cascades are hidden)"),
        "subscription_user_agent_in_effect"=>format!("rule '{rule}': a subscription source sends the User-Agent set in its settings, which earlier versions ignored (they chose one automatically)"),
        "client_dns_intercept_off"=>format!("settings.intercept_client_dns was {from}: client DNS is no longer intercepted by default (it caught anything on port 53, VPNs on that port and resolvers in the LAN too); turn it on again under Settings if needed"),
        "update_interval_raised"=>format!("settings.{items} was {from}, shorter than the 1h minimum of automatic updates: set to {}",n.s("to")),
        _=>n.s("code")
    }
}
pub(super) fn report(router: &Router, notices: &[Value]) {
    if notices.is_empty() {
        return;
    }
    for n in notices {
        eprintln!("Prokop: configuration migration: {}", notice(n))
    }
    silent(&mut router.module(
        "diagnostics/health",
        &[
            "record",
            "config_migration",
            "success",
            "",
            "",
            &json_text(&json!({"notices":notices})),
        ],
    ));
}

pub(super) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let mode = arg(args, 0);
    if mode == "migrate-fixture" {
        let mut m = Model::fixture(router, read_json(arg(args, 1)))?;
        m.apply(arg(args, 2));
        let result = json!({"changed":!m.ops.is_empty(),"config":m.export(),"operations":m.trace(),"removed_caches":m.removed,"notices":m.notices});
        println!("{}", json_text(&result));
        return Ok(0);
    }
    let mut db = router.cursor()?;
    if mode == "commit" {
        commit(&mut db)?;
        return Ok(0);
    }
    require(matches!(mode, "migrate" | "migrate-podkop" | "migrated"))?;
    if mode != "migrated" {
        subscriptions::upgrade_cache()?;
        remove_file(state_dir().join("server-country-cache.json"))
    }
    let package = uci::package();
    let loaded = db.check(json!(["load", package]))?;
    if mode == "migrated" {
        require(loaded && db.ask(json!(["get_all", package, "settings"]))?.is_object())?
    }
    let rows = db.ask(json!(["rows", package]))?;
    let mut m = Model::with_rows(router, values(&rows).to_vec(), false)?;
    m.apply(if mode == "migrate-podkop" {
        "podkop"
    } else {
        "prokop"
    });
    if m.ops.is_empty() {
        return Ok(0);
    }
    if mode == "migrated" {
        return Ok(1);
    }
    if write(&mut db, &m.ops).is_err() {
        eprintln!("Prokop: could not save the migrated configuration /etc/config/{package}");
        return Ok(1);
    }
    cleanup(&m.removed);
    report(router, &m.notices);
    Ok(0)
}
