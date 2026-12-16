#!/usr/bin/env ucode

let common = require("core.common");
let uci_core = require("core.uci");
let rule_config = require("config.rule");
let core_ip = require("core.ip");

let as_string = common.as_string;
let object_or_empty = common.object_or_empty;

const CONFIG_NAME = getenv("PROKOP_CONFIG_NAME") || "prokop";
const ITEM_TYPES = [
    "subscription_url",
    "section_interface",
    "urltest",
    "priority_group",
    "priority_level"
];

let item_sections = null;

function raw_option(section, key) {
    return object_or_empty(section)[key];
}

function option(section, key, fallback) {
    return common.option(section, key, fallback);
}

function bool_value(value, fallback) {
    if (value == null || value == "")
        return !!fallback;

    return common.bool_value(value);
}

function bool_option(section, key, fallback) {
    return bool_value(raw_option(section, key), fallback);
}

function list_value(section, key) {
    let value = raw_option(section, key);
    if (value == null)
        return [];
    if (type(value) == "array")
        return value;

    value = as_string(value);
    return value == "" ? [] : [ value ];
}

function whitespace_list_value(section, key) {
    let value = raw_option(section, key);
    if (type(value) == "array")
        return value;
    return common.list_option(section, key);
}

function section_name(section) {
    return option(section, ".name", "");
}

function empty_item_sections() {
    let result = {};
    for (let type_name in ITEM_TYPES) {
        result[type_name] = {
            by_name: {},
            list: []
        };
    }
    return result;
}

function add_item_section(index, type_name, section) {
    section = object_or_empty(section);
    let name = section_name(section);
    if (name == "")
        return;

    if (index[type_name] == null)
        index[type_name] = { by_name: {}, list: [] };
    index[type_name].by_name[name] = section;
    push(index[type_name].list, section);
}

function item_index_from_cursor(cursor, config_name) {
    let index = empty_item_sections();
    if (cursor == null)
        return index;

    config_name = as_string(config_name || CONFIG_NAME);
    for (let type_name in ITEM_TYPES) {
        try {
            cursor.foreach(config_name, type_name, function(section) {
                add_item_section(index, type_name, section);
            });
        }
        catch (e) {
        }
    }

    return index;
}

function fixture_section_list(data, type_name) {
    data = object_or_empty(data);
    let value = data[type_name];
    if (type(value) == "array")
        return value;
    if (type(value) == "object")
        return [ value ];

    let plural = data[type_name + "s"];
    return type(plural) == "array" ? plural : [];
}

function item_index_from_data(data) {
    let index = empty_item_sections();
    for (let type_name in ITEM_TYPES)
        for (let section in fixture_section_list(data, type_name))
            add_item_section(index, type_name, section);
    return index;
}

function item_index_from_uci() {
    let index = empty_item_sections();
    for (let type_name in ITEM_TYPES)
        for (let section in uci_core.section_objects(CONFIG_NAME, type_name))
            add_item_section(index, type_name, section);
    return index;
}

function set_item_sections(index) {
    item_sections = type(index) == "object" ? index : empty_item_sections();
}

function set_item_sections_from_cursor(cursor, config_name) {
    set_item_sections(item_index_from_cursor(cursor, config_name));
}

function set_item_sections_from_data(data) {
    set_item_sections(item_index_from_data(data));
}

function get_item_sections() {
    if (item_sections == null)
        item_sections = item_index_from_uci();
    return item_sections;
}

function child_section(type_name, item_id) {
    return object_or_empty(object_or_empty(object_or_empty(get_item_sections())[type_name]).by_name)[as_string(item_id)];
}

function owned_child_section(parent, type_name, item_id) {
    let child = child_section(type_name, item_id);
    if (type(child) != "object")
        return null;
    return option(child, "section", "") == section_name(parent) ? child : null;
}

function child_items(parent, type_name) {
    let result = [];
    for (let child in object_or_empty(object_or_empty(get_item_sections())[type_name]).list || [])
        if (option(child, "section", "") == section_name(parent))
            push(result, child);
    return result;
}

function child_items_by_owner(type_name, owner_key, owner_value) {
    owner_value = as_string(owner_value);
    let result = [];
    for (let child in object_or_empty(object_or_empty(get_item_sections())[type_name]).list || [])
        if (option(child, owner_key, "") == owner_value)
            push(result, child);
    return result;
}

function child_item_by_value(parent, type_name, value_key, value) {
    value = as_string(value);
    for (let child in child_items(parent, type_name))
        if (option(child, value_key, "") == value)
            return child;
    return null;
}

function child_option(child, key, fallback) {
    if (type(child) != "object")
        return as_string(fallback);
    return option(child, key, fallback);
}

function child_option_alias(child, keys, fallback) {
    if (type(child) != "object")
        return as_string(fallback);
    for (let key in keys) {
        let value = raw_option(child, key);
        if (value != null)
            return as_string(value);
    }
    return as_string(fallback);
}

function child_bool(child, key, fallback) {
    if (type(child) != "object")
        return !!fallback;
    return bool_option(child, key, fallback);
}

function child_list(child, key, fallback) {
    if (type(child) != "object")
        return fallback == null ? [] : fallback;
    let value = raw_option(child, key);
    if (value == null)
        value = fallback;
    if (value == null)
        return [];
    if (type(value) == "array")
        return value;

    value = as_string(value);
    return value == "" ? [] : [ value ];
}

function child_list_alias(child, keys, fallback) {
    if (type(child) == "object") {
        for (let key in keys) {
            let value = raw_option(child, key);
            if (value != null)
                return child_list(child, key, []);
        }
    }
    return fallback == null ? [] : fallback;
}

function child_values(parent, type_name, value_key, legacy_key) {
    let items = child_items(parent, type_name);
    if (length(items) > 0) {
        let result = [];
        for (let child in items) {
            let value = option(child, value_key, "");
            if (value != "")
                push(result, value);
        }
        return result;
    }
    return legacy_key == "" ? [] : whitespace_list_value(parent, legacy_key);
}

function settings_map(section, key) {
    let value = option(section, key, "");
    if (value == "")
        return {};

    try {
        value = json(value);
    }
    catch (e) {
        return {};
    }

    return object_or_empty(value);
}

function item_settings(section, key, item) {
    return object_or_empty(settings_map(section, key)[as_string(item)]);
}

function item_option(section, key, item, option_name, fallback) {
    let value = item_settings(section, key, item)[option_name];
    if (value == null)
        return as_string(fallback);
    return as_string(value);
}

function item_bool(section, key, item, option_name, fallback) {
    return bool_value(item_settings(section, key, item)[option_name], fallback);
}

function item_list(section, key, item, option_name, fallback) {
    let value = item_settings(section, key, item)[option_name];
    if (value == null)
        value = fallback;
    if (value == null)
        return [];
    if (type(value) == "array")
        return value;

    value = as_string(value);
    return value == "" ? [] : [ value ];
}

function is_legacy_connection_action(action) {
    action = as_string(action);
    return action == "proxy" || action == "outbound" || action == "vpn";
}

function is_connections_action(action) {
    action = as_string(action);
    return action == "connection" || is_legacy_connection_action(action);
}

// NET-6: a client with its own DNS server (8.8.8.8 hard-coded in a TV, an
// IoT device, Android without Private DNS) gets real addresses and passes
// by the domain rules and the kill-switch. intercept_client_dns sends its
// plain DNS (port 53) to the router's dnsmasq: "1" always, "auto" while a
// section has the kill-switch, "0" never (the default: NET-12, anything on
// port 53 is caught, a VPN to a server on 53 and a resolver in the LAN
// too). nft/apply.uc builds the rules; service/state.uc signs the decision.
function client_dns_intercept_enabled(settings, sections) {
    let value = lc(option(settings, "intercept_client_dns", "0"));
    if (index([ "1", "true", "yes", "on" ], value) >= 0)
        return true;
    if (value != "auto")
        return false;
    for (let section in sections) {
        if (type(section) == "object" && bool_option(section, "enabled", true) &&
            is_connections_action(option(section, "action", "")) && bool_option(section, "kill_switch", false))
            return true;
    }
    return false;
}

// A source network interface: a Linux interface name (at most 15
// characters, no spaces or slashes), optionally ending in nft's wildcard '*'
// (NET-9). The one reading of the validator, the nft tables, the kill-switch
// and device traffic: a name one of them took and another dropped left its
// clients routed by Prokop but not protected by the kill-switch (NET-14).
function valid_source_interface_name(value) {
    value = as_string(value);
    return length(value) <= 15 && value != "." && value != ".." && match(value, /^[A-Za-z0-9_.@:+-]+\*?$/) != null;
}

// NET-12: addresses the intercept leaves alone, by family: traffic to port
// 53 from them (a resolver in the LAN that asks the root servers) or to them
// (a VPN server on port 53, a resolver of a neighbouring network) is never
// redirected. config/validator.uc rejects what is not an address or a
// subnet; what slips through is ignored here.
function client_dns_intercept_exclusions(settings) {
    let result = { v4: [], v6: [] };
    let values = raw_option(settings, "intercept_client_dns_exclude");
    if (type(values) != "array")
        values = split(trim(as_string(values)), /[ \t\r\n]+/);
    for (let value in values) {
        value = trim(as_string(value));
        let family = core_ip.nft_ip_or_cidr(value) ? core_ip.ip_family(value) : 0;
        if (family == 4 && index(result.v4, value) < 0)
            push(result.v4, value);
        else if (family == 6 && index(result.v6, lc(value)) < 0)
            push(result.v6, lc(value));
    }
    return result;
}

function normalize_action(action) {
    action = as_string(action);
    return is_connections_action(action) ? "connection" : action;
}

function action(section) {
    return normalize_action(option(section, "action", ""));
}

function connection_urls(section) {
    return whitespace_list_value(section, "selector_proxy_links");
}

function subscription_urls(section) {
    return child_values(section, "subscription_url", "url", "subscription_urls");
}

function interfaces(section) {
    let items = child_values(section, "section_interface", "name", "");
    if (length(items) > 0)
        return items;

    let result = list_value(section, "interfaces");
    if (length(result) == 0) {
        let value = option(section, "interface", "");
        if (value != "")
            push(result, value);
    }
    return result;
}

function outbound_jsons(section) {
    let result = list_value(section, "outbound_jsons");
    if (length(result) == 0) {
        let value = option(section, "outbound_json", "");
        if (value != "")
            push(result, value);
    }
    return result;
}

function urltests(section) {
    let result = [];
    for (let child in child_items(section, "urltest")) {
        let id = section_name(child);
        if (id != "")
            push(result, id);
    }
    if (length(result) > 0)
        return result;

    return bool_option(section, "urltest_enabled", false) ? [ "urltest" ] : [];
}

function priority_groups(section) {
    let result = [];
    for (let child in child_items(section, "priority_group")) {
        let id = section_name(child);
        if (id != "")
            push(result, id);
    }
    return result;
}

function priority_group_child(section, value) {
    return owned_child_section(section, "priority_group", value);
}

function priority_group_settings(section, value) {
    let child = priority_group_child(section, value);
    return child != null ? child : {};
}

function priority_level_child(group_id, value) {
    let child = child_section("priority_level", value);
    if (type(child) != "object")
        return null;
    return option(child, "group", "") == as_string(group_id) ? child : null;
}

function priority_level_sort(left, right) {
    let left_order = int(option(left, "order", "0"), 10);
    let right_order = int(option(right, "order", "0"), 10);
    if (left_order != right_order)
        return left_order < right_order ? -1 : 1;

    let left_name = section_name(left);
    let right_name = section_name(right);
    return left_name == right_name ? 0 : (left_name < right_name ? -1 : 1);
}

function priority_level_items(group_id) {
    let result = child_items_by_owner("priority_level", "group", group_id);
    sort(result, priority_level_sort);
    return result;
}

function priority_levels(group_id) {
    let result = [];
    for (let child in priority_level_items(group_id)) {
        let id = section_name(child);
        if (id != "")
            push(result, id);
    }
    return result;
}

function community_lists(section) {
    return whitespace_list_value(section, "community_lists");
}

function rule_sets(section) {
    return whitespace_list_value(section, "rule_set");
}

function rule_sets_with_subnets(section) {
    return whitespace_list_value(section, "rule_set_with_subnets");
}

function combined_domain_condition_text(section) {
    if (type(raw_option(section, "domain")) != "array") {
        let value = option(section, "domain", "");
        if (value != "")
            return value;
    }

    return option(section, "domain_suffix_text", "");
}

function rule_condition_csv(section, key, kind) {
    return rule_config.rule_condition_csv_value(
        key,
        kind,
        option(section, key + "_text_mode", "0"),
        option(section, "conditions_text_mode", "0"),
        option(section, key + "_text", ""),
        option(section, key, ""),
        combined_domain_condition_text(section),
        option(section, "domain_suffix", "")
    );
}

function has_dns_matchers(section) {
    if (section.dns_mode == "native" && option(section, "remote_domain_lists", "") != "")
        return true;
    return rule_condition_csv(section, "domain", "domains") != "" ||
        rule_condition_csv(section, "domain_suffix", "domains") != "" ||
        rule_condition_csv(section, "domain_keyword", "generic") != "" ||
        rule_condition_csv(section, "domain_regex", "generic") != "" ||
        length(community_lists(section)) > 0 ||
        length(rule_sets(section)) > 0 ||
        length(rule_sets_with_subnets(section)) > 0 ||
        option(section, "domain_ip_lists", "") != "";
}

function list_option_value_from_array(values) {
    return join(" ", values || []);
}

function community_lists_value(section) {
    return list_option_value_from_array(community_lists(section));
}

function rule_sets_value(section) {
    return list_option_value_from_array(rule_sets(section));
}

function rule_sets_with_subnets_value(section) {
    return list_option_value_from_array(rule_sets_with_subnets(section));
}

function has_connection_sources(section) {
    return length(connection_urls(section)) > 0 ||
        length(subscription_urls(section)) > 0 ||
        length(interfaces(section)) > 0 ||
        length(outbound_jsons(section)) > 0;
}

function subscription_url_settings(section, value) {
    let child = child_item_by_value(section, "subscription_url", "url", value);
    return child != null ? child : item_settings(section, "subscription_url_settings", value);
}

function interface_settings(section, value) {
    let child = child_item_by_value(section, "section_interface", "name", value);
    return child != null ? child : item_settings(section, "interface_settings", value);
}

function interface_domain_resolver_enabled(section, value) {
    let child = child_item_by_value(section, "section_interface", "name", value);
    if (child != null)
        return child_bool(child, "domain_resolver_enabled", false);
    return item_bool(section, "interface_settings", value, "domain_resolver_enabled",
        bool_option(section, "domain_resolver_enabled", false));
}

function interface_domain_resolver_dns_type(section, value) {
    let child = child_item_by_value(section, "section_interface", "name", value);
    if (child != null)
        return child_option(child, "domain_resolver_dns_type", "udp");
    return item_option(section, "interface_settings", value, "domain_resolver_dns_type",
        option(section, "domain_resolver_dns_type", "udp") || "udp");
}

function interface_domain_resolver_dns_server(section, value) {
    let child = child_item_by_value(section, "section_interface", "name", value);
    if (child != null)
        return child_option(child, "domain_resolver_dns_server", "8.8.8.8");
    return item_option(section, "interface_settings", value, "domain_resolver_dns_server",
        option(section, "domain_resolver_dns_server", "8.8.8.8") || "8.8.8.8");
}

function urltest_child(section, value) {
    let child = owned_child_section(section, "urltest", value);
    if (child != null)
        return child;

    return child_item_by_value(section, "urltest", "id", value);
}

function urltest_settings(section, value) {
    let child = urltest_child(section, value);
    return child != null ? child : item_settings(section, "urltest_settings", value);
}

function subscription_update_enabled(section, value) {
    let child = child_item_by_value(section, "subscription_url", "url", value);
    if (child != null)
        return child_bool(child, "subscription_update_enabled", true);
    return item_bool(section, "subscription_url_settings", value, "subscription_update_enabled",
        bool_option(section, "subscription_update_enabled", true));
}

function subscription_update_interval(section, value) {
    let child = child_item_by_value(section, "subscription_url", "url", value);
    if (child != null)
        return child_option(child, "subscription_update_interval", "4h");
    return item_option(section, "subscription_url_settings", value, "subscription_update_interval",
        option(section, "subscription_update_interval", "4h") || "4h");
}

function subscription_dashboard_metadata_enabled(section, value) {
    let child = child_item_by_value(section, "subscription_url", "url", value);
    if (child != null)
        return child_bool(child, "show_dashboard_metadata", true);
    return item_bool(section, "subscription_url_settings", value, "show_dashboard_metadata", true);
}

// The User-Agent a subscription source names: user_agent of its
// subscription_url item (or of the legacy subscription_url_settings map).
function subscription_configured_user_agent(section, value) {
    let child = child_item_by_value(section, "subscription_url", "url", value);
    return trim(child != null
        ? child_option(child, "user_agent", "")
        : item_option(section, "subscription_url_settings", value, "user_agent", ""));
}

// D-17 (a), UC-090: a source that names a User-Agent sends it as it is (the
// podkop migration keeps the User-Agent of a 'url | UA' entry there);
// otherwise subscription/cache.uc tries the automatic profiles. An
// auto_user_agent left on by an earlier version still means automatic
// (config/migration.uc removes the option), and a User-Agent with control
// characters is never sent: a line break would add request headers.
function subscription_auto_user_agent(section, value) {
    let configured = subscription_configured_user_agent(section, value);
    if (configured == "" || match(configured, /[[:cntrl:]]/) != null)
        return true;

    let child = child_item_by_value(section, "subscription_url", "url", value);
    let automatic = child != null
        ? raw_option(child, "auto_user_agent")
        : item_settings(section, "subscription_url_settings", value).auto_user_agent;
    return bool_value(automatic, false);
}

// HWID is always generated from the router (subscription/cache.uc); the
// options of earlier versions are removed by config/migration.uc.
function subscription_auto_hwid(section, value) {
    return true;
}

function subscription_include_urltest_groups(section, value) {
    let child = child_item_by_value(section, "subscription_url", "url", value);
    if (child != null)
        return child_bool(child, "include_urltest_groups", true);
    return item_bool(section, "subscription_url_settings", value, "include_urltest_groups", true);
}

function subscription_hide_urltest_group_outbounds(section, value) {
    return true;
}

function subscription_hide_detour_outbounds(section, value) {
    return true;
}

function subscription_prefix_nodes(section, value) {
    let child = child_item_by_value(section, "subscription_url", "url", value);
    if (child != null)
        return child_bool(child, "prefix_nodes", false);
    return item_bool(section, "subscription_url_settings", value, "prefix_nodes", false);
}

function subscription_node_prefix(section, value) {
    if (!subscription_prefix_nodes(section, value))
        return "";

    let child = child_item_by_value(section, "subscription_url", "url", value);
    let prefix = child != null
        ? child_option(child, "node_prefix", "")
        : item_option(section, "subscription_url_settings", value, "node_prefix", "");
    return trim(as_string(prefix));
}

// R6 (cergo666/netshift 7b51b92e): the servers of one subscription source
// that go into the configuration: the first max_nodes of it, in its order,
// after the nodes the core cannot run are left out; 0 is no limit. A
// subscription of thousands of servers otherwise makes a configuration that
// a router with little memory cannot check or run. A source without the
// option takes the default; the sources that existed before the limit were
// given 0 by config/migration.uc, so an upgrade cuts nothing. A value that
// is not a number takes the default too (config/validator.uc refuses it).
const SUBSCRIPTION_MAX_NODES_DEFAULT = 500;
const SUBSCRIPTION_MAX_NODES_LIMIT = 100000;

function subscription_max_nodes_value(value) {
    value = trim(as_string(value));
    if (value == "")
        return SUBSCRIPTION_MAX_NODES_DEFAULT;
    if (match(value, /^[0-9]+$/) == null || length(value) > 6 || int(value, 10) > SUBSCRIPTION_MAX_NODES_LIMIT)
        return null;
    return int(value, 10);
}

// The raw max_nodes of a source ("" when unset).
function subscription_max_nodes_option(section, value) {
    let child = child_item_by_value(section, "subscription_url", "url", value);
    return trim(child != null
        ? child_option(child, "max_nodes", "")
        : item_option(section, "subscription_url_settings", value, "max_nodes", ""));
}

function subscription_max_nodes(section, value) {
    let result = subscription_max_nodes_value(subscription_max_nodes_option(section, value));
    return result == null ? SUBSCRIPTION_MAX_NODES_DEFAULT : result;
}

// C11: extra HTTP headers a subscription source sends ("Name: value", a
// list of its subscription_url item). The headers Prokop sets itself, and
// the ones that change the request framing, cannot be replaced here.
const SUBSCRIPTION_HEADERS_MAX = 16;
const SUBSCRIPTION_HEADER_MAX_LENGTH = 1024;
const SUBSCRIPTION_RESERVED_HEADERS = [ "user-agent", "x-hwid", "x-device-os", "x-device-model", "x-ver-os",
    "accept-language", "x-device-locale", "host", "content-length", "transfer-encoding", "connection",
    "proxy-authorization", "te", "upgrade", "expect", "cookie2" ];

// "" when entry is a header Prokop can send, otherwise why not.
function subscription_header_error(entry) {
    entry = as_string(entry);
    if (length(entry) > SUBSCRIPTION_HEADER_MAX_LENGTH)
        return "too long";
    if (match(entry, /[[:cntrl:]]/) != null)
        return "control characters";
    let colon = index(entry, ":");
    if (colon <= 0)
        return "not Name: value";
    let name = trim(substr(entry, 0, colon));
    if (match(name, /^[A-Za-z0-9!#$%&'*+.^_`|~-]+$/) == null)
        return "invalid name";
    if (index(SUBSCRIPTION_RESERVED_HEADERS, lc(name)) >= 0)
        return "reserved name";
    if (trim(substr(entry, colon + 1)) == "")
        return "empty value";
    return "";
}

// The valid headers of a source as "Name: value", in order, at most
// SUBSCRIPTION_HEADERS_MAX; invalid entries are left out.
function subscription_headers(section, value) {
    let child = child_item_by_value(section, "subscription_url", "url", value);
    let result = [];
    if (child == null)
        return result;
    for (let entry in child_list(child, "headers", [])) {
        if (length(result) >= SUBSCRIPTION_HEADERS_MAX)
            break;
        if (subscription_header_error(entry) != "")
            continue;
        let colon = index(entry, ":");
        push(result, trim(substr(entry, 0, colon)) + ": " + trim(substr(entry, colon + 1)));
    }
    return result;
}

function subscription_user_agent(section, value) {
    return subscription_auto_user_agent(section, value) ? "" : subscription_configured_user_agent(section, value);
}

// Always generated (subscription_auto_hwid): a configured hwid is never sent.
function subscription_hwid(section, value) {
    return "";
}

function subscription_download_section(section, value) {
    let child = child_item_by_value(section, "subscription_url", "url", value);
    if (child != null) {
        if (!child_bool(child, "download_via_proxy_enabled", false))
            return "";
        return child_option(child, "download_via_proxy_section", "");
    }

    if (!item_bool(section, "subscription_url_settings", value, "download_via_proxy_enabled", false))
        return "";

    return item_option(section, "subscription_url_settings", value, "download_via_proxy_section", "");
}

function urltest_check_interval(section, value) {
    let child = urltest_child(section, value);
    if (child != null)
        return child_option_alias(child, [ "check_interval", "urltest_check_interval" ], "3m");
    return item_option(section, "urltest_settings", value, "urltest_check_interval",
        option(section, "urltest_check_interval", "3m") || "3m");
}

function urltest_tolerance(section, value) {
    let child = urltest_child(section, value);
    if (child != null)
        return child_option_alias(child, [ "tolerance", "urltest_tolerance" ], "50");
    return item_option(section, "urltest_settings", value, "urltest_tolerance",
        option(section, "urltest_tolerance", "50") || "50");
}

function urltest_testing_url(section, value) {
    let child = urltest_child(section, value);
    if (child != null)
        return child_option_alias(child, [ "testing_url", "urltest_testing_url" ], "https://www.gstatic.com/generate_204");
    return item_option(section, "urltest_settings", value, "urltest_testing_url",
        option(section, "urltest_testing_url", "https://www.gstatic.com/generate_204") || "https://www.gstatic.com/generate_204");
}

function urltest_display_name(section, value) {
    let fallback = as_string(value);
    if (fallback == "urltest" && length(child_items(section, "urltest")) == 0)
        fallback = "Fastest";
    let child = urltest_child(section, value);
    if (child != null)
        return child_option_alias(child, [ "name", "display_name" ], fallback);
    return item_option(section, "urltest_settings", value, "display_name", fallback);
}

function urltest_idle_timeout(section, value) {
    let child = urltest_child(section, value);
    if (child != null)
        return child_option(child, "idle_timeout", "");
    return item_option(section, "urltest_settings", value, "idle_timeout", "");
}

function urltest_interrupt_exist_connections(section, value) {
    let child = urltest_child(section, value);
    if (child != null)
        return child_bool(child, "interrupt_exist_connections", true);
    return item_bool(section, "urltest_settings", value, "interrupt_exist_connections", true);
}

function urltest_filter_mode(section, value) {
    let child = urltest_child(section, value);
    if (child != null)
        return child_option_alias(child, [ "filter_mode", "urltest_filter_mode" ], "disabled");
    return item_option(section, "urltest_settings", value, "urltest_filter_mode",
        option(section, "urltest_filter_mode", "disabled") || "disabled");
}

function urltest_detect_server_country(section, value) {
    let child = urltest_child(section, value);
    if (child != null)
        return child_option(child, "detect_server_country", "flag_emoji");
    return item_option(section, "urltest_settings", value, "detect_server_country",
        option(section, "detect_server_country", "flag_emoji") || "flag_emoji");
}

function urltest_pin_dashboard(section, value) {
    let child = urltest_child(section, value);
    if (child != null)
        return child_bool(child, "pin_dashboard", true);
    return item_bool(section, "urltest_settings", value, "pin_dashboard", true);
}

function urltest_include_countries(section, value) {
    let child = urltest_child(section, value);
    if (child != null)
        return child_list_alias(child, [ "include_countries", "urltest_include_countries" ], []);
    return item_list(section, "urltest_settings", value, "urltest_include_countries",
        list_value(section, "urltest_include_countries"));
}

function urltest_include_outbounds(section, value) {
    let child = urltest_child(section, value);
    if (child != null)
        return child_list_alias(child, [ "include_outbounds", "urltest_include_outbounds" ], []);
    return item_list(section, "urltest_settings", value, "urltest_include_outbounds",
        list_value(section, "urltest_include_outbounds"));
}

function urltest_include_regex(section, value) {
    let child = urltest_child(section, value);
    if (child != null)
        return child_list_alias(child, [ "include_regex", "urltest_include_regex" ], []);
    return item_list(section, "urltest_settings", value, "urltest_include_regex",
        list_value(section, "urltest_include_regex"));
}

function urltest_include_proxy_parameters(section, value) {
    let child = urltest_child(section, value);
    return child != null ? child_bool(child, "include_proxy_parameters", false) : false;
}

function urltest_include_protocols(section, value) {
    let child = urltest_child(section, value);
    return child != null ? child_list(child, "include_protocols", []) : [];
}

function urltest_include_transports(section, value) {
    let child = urltest_child(section, value);
    return child != null ? child_list(child, "include_transports", []) : [];
}

function urltest_include_securities(section, value) {
    let child = urltest_child(section, value);
    return child != null ? child_list(child, "include_securities", []) : [];
}

function urltest_exclude_countries(section, value) {
    let child = urltest_child(section, value);
    if (child != null)
        return child_list_alias(child, [ "exclude_countries", "urltest_exclude_countries" ], []);
    return item_list(section, "urltest_settings", value, "urltest_exclude_countries",
        list_value(section, "urltest_exclude_countries"));
}

function urltest_exclude_outbounds(section, value) {
    let child = urltest_child(section, value);
    if (child != null)
        return child_list_alias(child, [ "exclude_outbounds", "urltest_exclude_outbounds" ], []);
    return item_list(section, "urltest_settings", value, "urltest_exclude_outbounds",
        list_value(section, "urltest_exclude_outbounds"));
}

function urltest_exclude_regex(section, value) {
    let child = urltest_child(section, value);
    if (child != null)
        return child_list_alias(child, [ "exclude_regex", "urltest_exclude_regex" ], []);
    return item_list(section, "urltest_settings", value, "urltest_exclude_regex",
        list_value(section, "urltest_exclude_regex"));
}

function urltest_exclude_proxy_parameters(section, value) {
    let child = urltest_child(section, value);
    return child != null ? child_bool(child, "exclude_proxy_parameters", false) : false;
}

function urltest_exclude_protocols(section, value) {
    let child = urltest_child(section, value);
    return child != null ? child_list(child, "exclude_protocols", []) : [];
}

function urltest_exclude_transports(section, value) {
    let child = urltest_child(section, value);
    return child != null ? child_list(child, "exclude_transports", []) : [];
}

function urltest_exclude_securities(section, value) {
    let child = urltest_child(section, value);
    return child != null ? child_list(child, "exclude_securities", []) : [];
}

function priority_group_display_name(section, value) {
    let child = priority_group_child(section, value);
    return child != null ? child_option(child, "name", as_string(value)) : as_string(value);
}

function priority_group_health_url(section, value) {
    let child = priority_group_child(section, value);
    return child != null ? child_option(child, "health_url", "https://www.gstatic.com/generate_204") : "https://www.gstatic.com/generate_204";
}

function priority_group_active_check_interval(section, value) {
    let child = priority_group_child(section, value);
    return child != null ? child_option(child, "active_check_interval", "5s") : "5s";
}

function priority_group_check_timeout(section, value) {
    let child = priority_group_child(section, value);
    return child != null ? child_option(child, "check_timeout", "2s") : "2s";
}

function priority_group_recovery_check_interval(section, value) {
    let child = priority_group_child(section, value);
    return child != null ? child_option(child, "recovery_check_interval", "15s") : "15s";
}

function priority_group_pick_fastest(section, value) {
    let child = priority_group_child(section, value);
    return child != null ? child_bool(child, "pick_fastest", false) : false;
}

// C15: a node of the group counts as working only when a real HTTPS
// download through it completes (singbox/priority.uc), not only the delay
// check. Off by default: each check downloads 32 KiB through the node.
function priority_group_payload_check(section, value) {
    let child = priority_group_child(section, value);
    return child != null ? child_bool(child, "payload_check", false) : false;
}

function priority_group_switch_to_faster_same_priority(section, value) {
    let child = priority_group_child(section, value);
    return child != null ? child_bool(child, "switch_to_faster_same_priority", false) : false;
}

function priority_group_fastest_check_interval(section, value) {
    let child = priority_group_child(section, value);
    return child != null ? child_option(child, "fastest_check_interval", "3m") : "3m";
}

function priority_group_interrupt_exist_connections(section, value) {
    let child = priority_group_child(section, value);
    return child != null ? child_bool(child, "interrupt_exist_connections", true) : true;
}

function priority_group_pin_dashboard(section, value) {
    let child = priority_group_child(section, value);
    return child != null ? child_bool(child, "pin_dashboard", true) : true;
}

function priority_level_display_name(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_option(child, "name", as_string(value)) : as_string(value);
}

function priority_level_order(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_option(child, "order", "0") : "0";
}

function priority_level_direct(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_bool(child, "direct", false) : false;
}

function priority_level_filter_mode(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_option(child, "filter_mode", "include") : "include";
}

// A priority level's include filters are country, server_name and regex,
// the names the Settings page writes (UC-175). Nothing writes the
// include_countries, include_outbounds and include_regex names of a URLTest
// group here; a hand-edited one is still read, but no longer shadows what
// the page wrote.
function priority_level_include_countries(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_list_alias(child, [ "country", "include_countries" ], []) : [];
}

function priority_level_include_outbounds(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_list_alias(child, [ "server_name", "include_outbounds" ], []) : [];
}

function priority_level_include_regex(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_list_alias(child, [ "regex", "include_regex" ], []) : [];
}

function priority_level_include_proxy_parameters(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_bool(child, "include_proxy_parameters", false) : false;
}

function priority_level_include_protocols(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_list(child, "include_protocols", []) : [];
}

function priority_level_include_transports(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_list(child, "include_transports", []) : [];
}

function priority_level_include_securities(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_list(child, "include_securities", []) : [];
}

function priority_level_exclude_countries(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_list(child, "exclude_countries", []) : [];
}

function priority_level_exclude_outbounds(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_list(child, "exclude_outbounds", []) : [];
}

function priority_level_exclude_regex(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_list(child, "exclude_regex", []) : [];
}

function priority_level_exclude_proxy_parameters(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_bool(child, "exclude_proxy_parameters", false) : false;
}

function priority_level_exclude_protocols(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_list(child, "exclude_protocols", []) : [];
}

function priority_level_exclude_transports(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_list(child, "exclude_transports", []) : [];
}

function priority_level_exclude_securities(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_list(child, "exclude_securities", []) : [];
}

function priority_level_countries(group_id, value) {
    return priority_level_include_countries(group_id, value);
}

function priority_level_outbounds(group_id, value) {
    return priority_level_include_outbounds(group_id, value);
}

function priority_level_regex(group_id, value) {
    return priority_level_include_regex(group_id, value);
}

function priority_level_detect_server_country(group_id, value) {
    let child = priority_level_child(group_id, value);
    return child != null ? child_option(child, "detect_server_country", "flag_emoji") : "flag_emoji";
}

function append_unique(result, seen, value) {
    value = as_string(value);
    if (value == "" || seen[value])
        return;
    seen[value] = true;
    push(result, value);
}

function subscription_download_targets(sections) {
    let result = [];
    let seen = {};

    for (let section in sections) {
        section = object_or_empty(section);
        let name = option(section, ".name", "");

        for (let source in subscription_urls(section)) {
            let target = subscription_download_section(section, source);
            if (target != "" && target != name)
                append_unique(result, seen, target);
        }
    }

    return result;
}

function subscription_download_target_port(sections, target, base_port) {
    target = as_string(target);
    base_port = int(base_port || 0);

    let targets = subscription_download_targets(sections);
    for (let i = 0; i < length(targets); i++)
        if (targets[i] == target)
            return base_port + 2 + i;

    return 0;
}

return {
    option,
    bool_option,
    list_value,
    whitespace_list_value,
    set_item_sections,
    set_item_sections_from_cursor,
    set_item_sections_from_data,
    settings_map,
    item_settings,
    item_option,
    item_bool,
    is_connections_action,
    client_dns_intercept_enabled,
    client_dns_intercept_exclusions,
    valid_source_interface_name,
    normalize_action,
    action,
    connection_urls,
    subscription_urls,
    interfaces,
    outbound_jsons,
    urltests,
    community_lists,
    rule_sets,
    rule_sets_with_subnets,
    has_dns_matchers,
    community_lists_value,
    rule_sets_value,
    rule_sets_with_subnets_value,
    has_connection_sources,
    subscription_url_settings,
    interface_settings,
    urltest_settings,
    subscription_update_enabled,
    subscription_update_interval,
    subscription_dashboard_metadata_enabled,
    subscription_configured_user_agent,
    subscription_auto_user_agent,
    subscription_auto_hwid,
    subscription_include_urltest_groups,
    subscription_max_nodes,
    subscription_max_nodes_option,
    subscription_max_nodes_value,
    SUBSCRIPTION_MAX_NODES_DEFAULT,
    subscription_hide_urltest_group_outbounds,
    subscription_hide_detour_outbounds,
    subscription_prefix_nodes,
    subscription_node_prefix,
    subscription_user_agent,
    subscription_headers,
    subscription_header_error,
    subscription_hwid,
    subscription_download_section,
    interface_domain_resolver_enabled,
    interface_domain_resolver_dns_type,
    interface_domain_resolver_dns_server,
    urltest_check_interval,
    urltest_tolerance,
    urltest_testing_url,
    urltest_display_name,
    urltest_idle_timeout,
    urltest_interrupt_exist_connections,
    urltest_filter_mode,
    urltest_detect_server_country,
    urltest_pin_dashboard,
    urltest_include_countries,
    urltest_include_outbounds,
    urltest_include_regex,
    urltest_include_proxy_parameters,
    urltest_include_protocols,
    urltest_include_transports,
    urltest_include_securities,
    urltest_exclude_countries,
    urltest_exclude_outbounds,
    urltest_exclude_regex,
    urltest_exclude_proxy_parameters,
    urltest_exclude_protocols,
    urltest_exclude_transports,
    urltest_exclude_securities,
    priority_groups,
    priority_group_settings,
    priority_levels,
    priority_group_display_name,
    priority_group_health_url,
    priority_group_active_check_interval,
    priority_group_check_timeout,
    priority_group_recovery_check_interval,
    priority_group_pick_fastest,
    priority_group_payload_check,
    priority_group_switch_to_faster_same_priority,
    priority_group_fastest_check_interval,
    priority_group_interrupt_exist_connections,
    priority_group_pin_dashboard,
    priority_level_display_name,
    priority_level_order,
    priority_level_direct,
    priority_level_filter_mode,
    priority_level_include_countries,
    priority_level_include_outbounds,
    priority_level_include_regex,
    priority_level_include_proxy_parameters,
    priority_level_include_protocols,
    priority_level_include_transports,
    priority_level_include_securities,
    priority_level_exclude_countries,
    priority_level_exclude_outbounds,
    priority_level_exclude_regex,
    priority_level_exclude_proxy_parameters,
    priority_level_exclude_protocols,
    priority_level_exclude_transports,
    priority_level_exclude_securities,
    priority_level_countries,
    priority_level_outbounds,
    priority_level_regex,
    priority_level_detect_server_country,
    subscription_download_targets,
    subscription_download_target_port
};
