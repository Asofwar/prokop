//! Public /usr/bin/prokop contract: positional padding and arity, aliases,
//! exit status and the read-only subset allowed during full removal.
use super::*;
use commands::COMMANDS;
use std::os::unix::process::CommandExt;

fn allowed_during_removal(allowed: bool, name: &str, verb: &str) -> bool {
    allowed || name == "clash_api" && verb.starts_with("get_")
}
pub(crate) fn run(argv: &[OsString]) -> ExitCode {
    let Some(args) = argv.iter().map(|a| a.to_str()).collect::<Option<Vec<_>>>() else {
        return ExitCode::from(2);
    };
    let name = arg(&args, 0);
    let Some(&(_, module, op, count, allowed)) = COMMANDS.iter().find(|row| row.0 == name) else {
        print!(
            "Usage: {} COMMAND\n\n{}",
            prokop_bin(),
            include_str!("usage.txt")
        );
        return ExitCode::FAILURE;
    };
    let lib = env_or("PROKOP_LIB", "/usr/lib/prokop");
    let router = Router::native(&lib);
    if !allowed_during_removal(allowed, name, arg(&args, 1)) && uninstall::busy(&router) {
        eprintln!("Prokop full removal is in progress");
        return ExitCode::FAILURE;
    }
    let mut rest = vec![op];
    rest.extend((1..=count).map(|i| arg(&args, i)));
    // PID file owners and configuration transactions need
    // canonical worker argv before the first lock. Preserve the PID
    // so init, LuCI and removal can identify the operation via /proc.
    let polling = module == "service/ui" && matches!(op, "get-ui-state" | "get-ui-capabilities");
    if !polling
        && matches!(
            module,
            "service/lifecycle"
                | "components/updates"
                | "autotune/manager"
                | "config/snapshots"
                | "config/urltest_override"
                | "autotune/apply"
                | "autotune/isolation"
                | "service/ui"
        )
    {
        let err = router.module(module, &rest).exec();
        eprintln!("{err}");
        return ExitCode::FAILURE;
    }
    execute_handler(&router, module, &rest)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_commands_have_handlers() {
        let mut names = std::collections::HashSet::new();
        for &(name, module, ..) in COMMANDS {
            assert!(names.insert(name) && supported(module), "{name}: {module}");
        }
        assert_eq!(names.len(), 128);
    }
    #[test]
    fn removal_contract() {
        let allowed="core_releases device_policy_status priority_health node_probe_list profiles_list profile_diff smart_detect_status
stop disable killswitch_disable dnsmasq_restore restore_dnsmasq package_prerm full_uninstall uninstall
killswitch_status show_config show_version show_sing_box_config show_sing_box_version
check_proxy check_nft check_nft_rules check_sing_box check_logs check_sing_box_logs check_fakeip
check_zapret_runtime check_zapret2_runtime check_byedpi_runtime check_dns_available check_environment
get_status get_outbound_metadata get_subscription_metadata get_sing_box_status get_zapret_status
get_zapret2_status get_byedpi_status get_system_info get_ui_capabilities get_ui_state
get_health_status get_history get_readonly_config_sections get_dashboard_runtime_metadata
route_trace device_traffic delivery_status connectivity_test service_probe service_probe_list global_check support_report config_snapshot_list config_snapshot_diff
group_preview
service_action_status latency_test_status component_action_status subscription_update_status get_list_update_status
component_update_check_cache prokop_releases autotune_status autotune_target autotune_groups
autotune_list_domains autotune_run_status validate_nfqws_strategy_json
validate_nfqws2_strategy_json validate_byedpi_strategy_json notify_status";
        let refused="health_repair profile_save profile_activate profile_remove smart_detect_run
route_probe scenario temporary_node node_probe_multi node_probe_check node_probe_lease node_probe_release
start main restart reload enable dns_failover_apply
list_update list_update_if_due list_update_async subscription_update subscription_update_async subscription_update_if_due
service_action_async latency_test_async ui_action_ack neutralize_zapret_defaults
component_action component_action_async component_updates_if_due package_postinst luci_postinst
config_snapshot_create config_snapshot_restore config_snapshot_delete
config_snapshot_clear history_clear history_retention_set
urltest_override_save urltest_override_reset
autotune_policy_set autotune_target_set autotune_target_remove autotune_run autotune_run_async
autotune_apply autotune_apply_async autotune_rollback autotune_if_due killswitch_sync
notify_test notify_tick notify_flush clash_api";
        for &(name, _, _, _, flag) in COMMANDS {
            assert_eq!(
                flag,
                allowed.split_whitespace().any(|n| n == name),
                "{name}"
            );
            assert_ne!(
                flag,
                refused.split_whitespace().any(|n| n == name),
                "{name}"
            );
        }
        for op in [
            "get_proxies",
            "get_connections",
            "get_proxy_latency",
            "get_proxy_latencies",
            "get_group_latency",
        ] {
            assert!(allowed_during_removal(false, "clash_api", op));
        }
        for op in [
            "",
            "set_group_proxy",
            "close_connection",
            "close_all_connections",
        ] {
            assert!(!allowed_during_removal(false, "clash_api", op));
        }
        for alias in ["full_uninstall", "uninstall"] {
            assert!(COMMANDS.contains(&(alias, "components/uninstall", "start", 0, true)));
        }
    }
}
