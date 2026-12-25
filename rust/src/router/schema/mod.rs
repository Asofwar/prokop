//! Resolve application defaults and UCI options inside the owning worker.
//! Each operation reads every package at most once, including related rows.
use super::*;
use uci::Cursor;
mod conditions;
mod connections;
pub(super) use connections::{filters, profile_map, Resolver};
#[cfg(test)]
mod contracts;
mod defaults;
pub(super) mod metadata;
mod snapshot;

fn bool_default(s: &Value, key: &str, default: bool) -> bool {
    if s[key].is_null() || s[key] == "" {
        default
    } else {
        s.on(key)
    }
}

fn constants(db: &mut Cursor) -> Result<Value> {
    let mut map = json!({});
    let mirror = match env::var("PROKOP_MIRROR_BASE_URL") {
        Ok(value) => value,
        Err(_) => db.get("prokop.settings.mirror_base_url")?,
    };
    let mirror = mirror.trim_end_matches('/');
    for &(name, parent, fallback) in defaults::DEFAULTS {
        let setting = match name {
            "PROKOP_MIRROR_BASE_URL" => mirror.into(),
            "SB_DNS_INBOUND_ADDRESS" => env_or(name, fallback),
            _ => env::var(name).unwrap_or_else(|_| {
                if name == "PROKOP_CONFIG" {
                    return format!("/etc/config/{}", map.s("PROKOP_CONFIG_NAME"));
                }
                if name == "PROKOP_LUCI_VIEW_DIR" {
                    return format!(
                        "/www/luci-static/resources/view/{}",
                        map.s("PROKOP_LUCI_VIEW_NAMESPACE")
                    );
                }
                if !parent.is_empty() {
                    return map.s(parent) + fallback;
                }
                if !mirror.is_empty() {
                    if let Some((_, path)) = defaults::MIRRORS.iter().find(|(key, _)| *key == name)
                    {
                        return compat::mirrors::list(mirror, path);
                    }
                }
                fallback.to_owned()
            }),
        };
        map[name] = setting.into();
    }
    Ok(map)
}

fn embedded(source: &str) -> Result<Value> {
    serde_json::from_str(source)
        .map_err(|_| Failure(1, "Invalid built-in configuration table".into()))
}

fn provider(db: &mut Cursor, constants: &Value, request: &Value) -> Result<Value> {
    let kind = request.s("kind");
    let bye = kind == "byedpi";
    let binary = match kind.as_str() {
        "zapret" => "nfqws",
        "zapret2" => "nfqws2",
        "byedpi" => "ciadpi",
        _ => return Err(invalid("Unknown provider")),
    };
    let prefix = kind.to_ascii_uppercase();
    let nf = binary.to_ascii_uppercase();
    let option = |key: &str| constants.s(&format!("{prefix}_{key}"));
    let mut config = json!({
        "state_dir":option("STATE_DIR"),"pid_dir":option("PID_DIR"),"child_pid_dir":option("CHILD_PID_DIR"),
        "log_dir":option("LOG_DIR"),"binary_name":binary,"package_name":kind
    });
    if bye {
        config["service_init"] = option("SERVICE_INIT").into();
        config["binary"] = option("BIN").into();
        config["provider_bin"] = option("BIN").into();
        config["strategy_option"] = "byedpi_cmd_opts".into();
        config["default_strategy"] = option("DEFAULT_CMD_OPTS").into();
        config["respawn_delay"] = option("RESPAWN_DELAY").into();
    } else {
        for key in [
            "kind",
            "action",
            "config_name",
            "status_label",
            "check_prefix",
        ] {
            config[key] = json!(kind);
        }
        for key in [
            "provider_files_dir",
            "provider_ipset_dir",
            "route_mark_base",
            "queue_base",
            "queue_range_size",
            "desync_mark",
            "desync_mark_postnat",
        ] {
            config[key] = option(&key.to_ascii_uppercase()).into();
        }
        config["binary"] = option(&format!("{nf}_BIN")).into();
        config["provider_bin"] = option(&format!("PROVIDER_{nf}_BIN")).into();
        config["respawn_delay"] = option(&format!("{nf}_RESPAWN_DELAY")).into();
        config["strategy_option"] = format!("{binary}_opt").into();
        config["default_strategy"] = option(&format!("DEFAULT_{nf}_OPT")).into();
        config["validator_kind"] = binary.into();
        config["service_init"] = format!("/etc/init.d/{kind}").into();
        config["luci_package"] = format!("luci-app-{kind}").into();
        config["luci_menu"] = format!("/usr/share/luci/menu.d/luci-app-{kind}.json").into();
        config["luci_acl"] = format!("/usr/share/rpcd/acl.d/luci-app-{kind}.json").into();
        let mark = option("DESYNC_MARK");
        if kind == "zapret" {
            config["legacy_default_strategy"] = option("LEGACY_DEFAULT_NFQWS_OPT").into();
            config["legacy_runtime_base"] = option("LEGACY_RUNTIME_BASE_DIR").into();
            config["provider_base_dir"] = option("PROVIDER_BASE_DIR").into();
            config["hostlist_dir"] = option("HOSTLIST_DIR").into();
            config["base_args"] = json!([format!("--dpi-desync-fwmark={mark}")]);
        } else {
            let lua = option("PROVIDER_LUA_DIR");
            config["legacy_runtime_base"] = "".into();
            config["hostlist_dir"] = "".into();
            config["legacy_default_strategy"] = "".into();
            config["provider_lua_dir"] = json!(lua);
            config["base_args"] = json!([
                format!("--fwmark={mark}"),
                format!("--lua-init=@{lua}/zapret-lib.lua"),
                format!("--lua-init=@{lua}/zapret-antidpi.lua"),
                format!("--lua-init=@{lua}/zapret-auto.lua")
            ]);
        }
    }
    if request.on("sections") {
        config["settings"] = db.section(&uci::package(), "settings");
        if !config["settings"].is_object() {
            config["settings"] = json!({})
        }
        config["sections"] = db.sections(&uci::package(), "section");
        if !bye && Path::new("/etc/config").join(&kind).exists() {
            config["standalone"] = db.exists(&format!("{kind}.config"))?.into();
        }
    }
    Ok(config)
}

pub(super) fn data(router: &Router, operation: &str, request: &Value) -> Result<Value> {
    let mut db = router.cursor()?;
    match operation {
        "catalog" => return embedded(include_str!("components.json")),
        "service-template" => {
            return Ok(include_str!("sing-box.init")
                .replace(
                    "@MARKER@",
                    &env_or(
                        "SB_MANAGED_SERVICE_MARKER",
                        "Prokop managed sing-box service for binary variants",
                    ),
                )
                .into())
        }
        _ => (),
    }
    let c = constants(&mut db)?;
    match operation {
        "constants" => Ok(c),
        "settings" => snapshot::settings(&mut db, request, c),
        "network" => snapshot::network(&mut db, request, &c),
        "subscriptions" => snapshot::subscriptions(&mut db, request, &c),
        "native-sections" => Ok(snapshot::native(&mut db)),
        "provider" => provider(&mut db, &c, request),
        "list-sources" => {
            let mut result = json!({"mirror":c["PROKOP_MIRROR_BASE_URL"],"github":c["GITHUB_RAW_URL"],
             "bootstrap":db.get(&format!("{}.settings.bootstrap_dns_server",uci::package()))?});
            for (k, v) in c
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(k, _)| k.starts_with("SRS_"))
            {
                result[k] = v.clone()
            }
            Ok(result)
        }
        "autotune-templates" => {
            let mut entries = embedded(include_str!("autotune.json"))?;
            for row in array(&mut entries) {
                if row["provider"] == "zapret2" {
                    row["nfqws_opt"] = row
                        .s("nfqws_opt")
                        .replace("/opt/zapret2/files", &c.s("ZAPRET2_PROVIDER_FILES_DIR"))
                        .into();
                }
            }
            Ok(json!({"constants":c,"entries":entries}))
        }
        "migration-tables" => {
            let mut tables = embedded(include_str!("migration.json"))?;
            for k in [
                "ZAPRET_DEFAULT_NFQWS_OPT",
                "ZAPRET_LEGACY_DEFAULT_NFQWS_OPT",
            ] {
                tables["defaults"][k.to_ascii_lowercase()] = c[k].clone()
            }
            Ok(tables)
        }
        _ => Err(invalid("Unknown configuration view")),
    }
}
