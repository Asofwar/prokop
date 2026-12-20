#!/usr/bin/env ucode
// The schema is shared with LuCI, validation and the reload signature.
// Read all UCI data for an operation in a single cursor/session. No
// generation, policy application or service transitions in this adapter.
let fs = require("fs");
let common = require("core.common");
let uci = require("core.uci");
if (ARGV[0] == "constants") {
    common.write_json(require("core.constants"));
    exit(0);
}
if (ARGV[0] == "autotune-templates") {
    common.write_json({ constants: require("core.constants"), entries: require("autotune.catalog").entries() });
    exit(0);
}
if (ARGV[0] == "migration-tables") {
    common.write_json(require("config.migration").tables());
    exit(0);
}
if (ARGV[0] == "catalog") {
    common.write_json(require("components.catalog").ACTIONS);
    exit(0);
}
if (ARGV[0] == "list-sources") {
    let c = require("core.constants");
    let result = { mirror: c.PROKOP_MIRROR_BASE_URL, github: c.GITHUB_RAW_URL,
        bootstrap: uci.get((getenv("PROKOP_CONFIG_NAME") || "prokop") + ".settings.bootstrap_dns_server") };
    for (let key, value in c)
        if (index(key, "SRS_") == 0)
            result[key] = value;
    common.write_json(result);
    exit(0);
}
if (ARGV[0] == "native-sections") {
    let sections = [];
    for (let section in uci.section_objects(getenv("PROKOP_CONFIG_NAME") || "prokop", "section")) {
        if (section.dns_mode != "native")
            continue;
        push(sections, { ".name": section[".name"], dns_mode: section.dns_mode,
            enabled: section.enabled, kill_switch: section.kill_switch,
            __inputs: { tunnel: require("config.native").tunnel(section) } });
    }
    common.write_json(sections);
    exit(0);
}
let connections = require("config.connections");
let conditions = require("routing.rule_conditions");
let native = require("config.native");
let profiles = require("config.ai_privacy");

function items(data, key) {
    if (type(data[key]) == "array")
        return data[key];
    if (type(data[key]) == "object")
        return [ data[key] ];
    return common.array_or_empty(data[key + "s"]);
}

function fields(prefix, owner, id, names) {
    let item = { id };
    for (let key in split(names, " "))
        item[key] = connections[prefix + "_" + key](owner, id);
    return item;
}

function filters(prefix, owner, id) {
    let item = fields(prefix, owner, id, "filter_mode detect_server_country display_name");
    for (let side in [ "include", "exclude" ]) {
        for (let key in [ "countries", "outbounds", "regex", "proxy_parameters", "protocols", "transports", "securities" ]) {
            let field = side + "_" + key;
            item[field] = connections[prefix + "_" + field](owner, id);
        }
    }
    return item;
}

function group(section, id) {
    let group = fields("priority_group", section, id,
        "display_name health_url active_check_interval check_timeout fastest_check_interval interrupt_exist_connections payload_check pick_fastest pin_dashboard recovery_check_interval switch_to_faster_same_priority");
    group.levels = [];
    for (let level in connections.priority_levels(id)) {
        let item = filters("priority_level", id, level);
        item.direct = connections.priority_level_direct(id, level);
        item.order = connections.priority_level_order(id, level);
        push(group.levels, item);
    }
    return group;
}

function urltest(section, id) {
    let item = filters("urltest", section, id);
    for (let key in [ "testing_url", "check_interval", "idle_timeout", "interrupt_exist_connections", "tolerance", "pin_dashboard" ])
        item[key] = connections["urltest_" + key](section, id);
    return item;
}

function source_inputs(section, state) {
    let result = [];
    for (let url in connections.subscription_urls(section))
        push(result, fields("subscription", section, url,
            "download_section dashboard_metadata_enabled hide_detour_outbounds hide_urltest_group_outbounds hwid include_urltest_groups max_nodes node_prefix user_agent" +
            (state ? " update_enabled update_interval auto_user_agent auto_hwid prefix_nodes headers" : "")));
    return result;
}

function subscription_inputs(request) {
    let fixture = request.fixture ? common.object_or_empty(common.read_json_file(request.fixture)) : null;
    let name = getenv("PROKOP_CONFIG_NAME") || "prokop";
    if (fixture != null)
        connections.set_item_sections_from_data(fixture);
    else
        uci.load(name);
    let sections = fixture != null ? items(fixture, "section") : uci.section_objects(name, "section");
    let settings = fixture != null ? fixture.settings : uci.get_all(name, "settings");
    let rules = [];
    for (let section in sections) {
        push(rules, {
            ".name": section[".name"], enabled: section.enabled, action: section.action, label: section.label,
            __inputs: {
                sources: source_inputs(section, true),
                urls: length(connections.connection_urls(section)),
                interfaces: length(connections.interfaces(section)),
                jsons: length(connections.outbound_jsons(section))
            }
        });
    }
    return { sections: rules, settings: common.object_or_empty(settings), version: require("core.constants").PROKOP_VERSION };
}

function section_data(section, state) {
    let sources = conditions.legacy_condition_values(section, "source_ip_cidr");
    let excluded = conditions.legacy_condition_values(section, "excluded_source_ip_cidr");
    // Only source-aware DNS needs this second pass over domain conditions.
    // Validation and runtime signatures still consume the full snapshot.
    let check_dns = state || length(sources) || length(excluded);
    let data = {
        domains: conditions.domain_conditions(section),
        devices: {},
        ports: require("config.rule").text_list_values(common.option(section, "ports_text", ""), "comma-space"),
        source_ip_cidr: sources,
        excluded_source_ip_cidr: excluded,
        ip_cidr: conditions.legacy_condition_values(section, "ip_cidr"),
        privacy: profiles.domains(section),
        tunnel: native.tunnel(section),
        has_dns_matchers: check_dns ? connections.has_dns_matchers(section) : null,
        community: connections.community_lists(section),
        rule_sets: connections.rule_sets(section),
        subnets: connections.rule_sets_with_subnets(section),
        urls: connections.connection_urls(section),
        jsons: connections.outbound_jsons(section),
        interfaces: [],
        sources: source_inputs(section, state),
        urltests: [],
        groups: []
    };
    for (let key in [ "source_ip_cidr", "excluded_source_ip_cidr", "fully_routed_ips" ])
        data.devices[key] = conditions.device_values(section, key);
    for (let name in connections.interfaces(section))
        push(data.interfaces, fields("interface_domain_resolver", section, name, "enabled dns_type dns_server"));
    for (let id in connections.urltests(section))
        push(data.urltests, urltest(section, id));
    for (let id in connections.priority_groups(section))
        push(data.groups, group(section, id));
    return data;
}

// The generator reads canonical conditions from __inputs. Keep raw
// options for validation, but never send both forms to the generator.
function compact_section(section, data) {
    for (let key in [ "domain", "domain_suffix", "domain_keyword", "domain_regex",
                      "ip_cidr", "source_ip_cidr", "excluded_source_ip_cidr" ]) {
        delete section[key];
        delete section[key + "_text"];
    }
    for (let key in [ "selector_proxy_links", "outbound_json", "outbound_jsons", "subscription_urls",
                      "interfaces", "interface", "community_lists", "rule_set", "rule_set_with_subnets" ])
        delete section[key];
    for (let key in keys(data.devices)) {
        let set = data.devices[key];
        if (!length(set.ips) && !length(set.macs) && !length(set.invalid_macs))
            delete data.devices[key];
    }
    for (let obj in [ data.domains, data ]) {
        for (let key in keys(obj)) {
            let v = obj[key];
            if (v == null || ((type(v) == "array" || type(v) == "object") && !length(v)))
                delete obj[key];
        }
    }
}

function snapshot(request) {
    let fixture = request.fixture ? common.object_or_empty(common.read_json_file(request.fixture)) : null;
    let name = request.name || "prokop";
    if (fixture != null)
        connections.set_item_sections_from_data(fixture);
    else
        uci.load(name);
    let settings = common.object_or_empty(fixture != null ? fixture.settings : uci.get_all(name, "settings"));
    let sections = fixture != null ? items(fixture, "section") : uci.section_objects(name, "section");
    let enabled = filter(sections, common.section_enabled);
    let selected = request.validation ? sections : enabled;
    let targets = request.validation ? null : connections.subscription_download_targets(sections);
    let privacy = false;
    for (let section in selected) {
        let data = section_data(section, request.validation);
        if (request.validation) {
            data.legacy = {};
            for (let key in [ "domain", "domain_keyword", "domain_regex" ])
                data.legacy[key] = conditions.legacy_condition_values(section, key);
            for (let source in data.sources) {
                source.configured_user_agent = connections.subscription_configured_user_agent(section, source.id);
                source.max_nodes_option = connections.subscription_max_nodes_option(section, source.id);
            }
        }
        if (length(data.privacy))
            privacy = true;
        if (!request.validation)
            compact_section(section, data);
        section.__inputs = data;
    }
    settings.__intercept = connections.client_dns_intercept_enabled(settings, selected);
    let dnsmasq = null;
    if (privacy || request.validation)
        dnsmasq = fixture != null ? common.object_or_empty(fixture.dhcp_dnsmasq) : uci.get_all("dhcp", "@dnsmasq[0]");
    let overrides = request.validation && fixture != null ? items(fixture, "urltest_override")
        : uci.section_objects(getenv("PROKOP_CONFIG_NAME") || "prokop", "urltest_override");
    let constants = require("core.constants");
    if (request.validation) {
        settings.__alice = require("config.alice").config(settings);
        let dns_port = uci.section_objects("dhcp", "dnsmasq")[0]?.port;
        return { settings, sections, overrides, constants, dnsmasq, dns_port };
    }
    settings.__shared_cidrs = require("core.ip").CLOUDFLARE_SHARED_CIDRS;
    settings.__voice_ports = require("core.ip").DISCORD_VOICE_PORTS_NFT;
    settings.__feeds = {
        base: constants.SRS_MAIN_URL,
        ads_hagezi_pro: constants.SRS_ADS_HAGEZI_PRO_URL,
        supercell: constants.SRS_SUPERCELL_URL,
        github: constants.SRS_GITHUB_URL
    };
    return { settings, sections: enabled, dnsmasq, targets, overrides };
}

// Resolve values that belong to the option schema. The worker assembles
// signatures in their original key order, including the boolean encodings.
function network(request) {
    let fixture = request.fixture ? common.object_or_empty(common.read_json_file(request.fixture)) : null;
    let name = getenv("PROKOP_CONFIG_NAME") || "prokop";
    if (fixture != null)
        connections.set_item_sections_from_data(fixture);
    else
        uci.load(name);
    let settings = common.object_or_empty(fixture != null ? fixture.settings : uci.get_all(name, "settings"));
    let sections = fixture != null ? items(fixture, "section") : uci.section_objects(name, "section");
    if (request.section)
        sections = fixture != null ? filter(sections, s => s[".name"] == request.section) : [ uci.get_all(name, request.section) ];
    sections = filter(sections, s => type(s) == "object");
    let alice = require("config.alice");
    let rule = require("config.rule");
    settings.__alice = alice.config(settings);
    settings.__alice.interfaces_nft = alice.nft_interface_elements(settings.__alice.interfaces);
    settings.__intercept = connections.client_dns_intercept_enabled(settings, sections);
    settings.__excluded = connections.client_dns_intercept_exclusions(settings);
    settings.__shared_cidrs = require("core.ip").CLOUDFLARE_SHARED_CIDRS;
    settings.__voice_ports = require("core.ip").DISCORD_VOICE_PORTS_NFT;
    let first = common.bool_value(trim(common.option(settings, "nfqws_first_packets", "")));
    let defaults = {};
    for (let s in sections) {
        let data = request.state ? section_data(s, true) : {
            devices: {},
            tunnel: native.tunnel(s),
            has_dns_matchers: connections.has_dns_matchers(s),
            community: connections.community_lists(s),
            rule_sets: connections.rule_sets(s),
            subnets: request.updates ? connections.rule_sets_with_subnets(s) : connections.rule_sets_with_subnets_value(s)
        };
        if (request.updates)
            data.sources = source_inputs(s, true);
        data.community_nft = rule.filter_community_subnet_lists_value(connections.community_lists_value(s));
        if (request.privacy && s.ai_privacy)
            data.privacy = profiles.domains(s);
        if (s.dns_mode == "native")
            data.native_signature = native.nft_signature(s);
        for (let key in [ "source_ip_cidr", "excluded_source_ip_cidr", "fully_routed_ips" ])
            data.devices[key] = conditions.device_values(s, key);
        if (first && (s.action == "zapret" || s.action == "zapret2")) {
            if (defaults[s.action] == null)
                defaults[s.action] = require("providers." + s.action + ".common").config({ constants: require("core.constants") }).default_strategy;
            data.default_strategy = defaults[s.action];
        }
        s.__inputs = data;
    }
    if (request.state) {
        let values = { settings, sections, max_nodes: connections.SUBSCRIPTION_MAX_NODES_DEFAULT };
        if (fixture != null) {
            values.dnsmasq = fixture.dhcp_dnsmasq;
            values.legacy = fixture.legacy_dnsmasq_present;
            values.mwan = fixture.runtime?.mwan3_active;
        }
        else {
            values.dnsmasq = {};
            for (let key in [ "server", "noresolv", "cachesize", "prokop_server", "prokop_noresolv", "prokop_cachesize" ])
                values.dnsmasq[key] = uci.get("dhcp.@dnsmasq[0]." + key);
            values.legacy = uci.exists("dhcp.prokop");
            values.mwan_interfaces = uci.section_objects("mwan3", "interface");
        }
        return values;
    }
    let dnsmasq = request.dhcp ? uci.section_objects("dhcp", "dnsmasq")[0] : null;
    return { settings, sections, dnsmasq };
}

// Read provider defaults. The worker validates all rules before starting any processes.
function provider_inputs(request) {
    let kind = request.kind;
    let bye = kind == "byedpi";
    let name = getenv("PROKOP_CONFIG_NAME") || "prokop";
    let cfg = {};
    if (bye) {
        let dir = getenv("BYEDPI_STATE_DIR") || "/var/run/prokop/byedpi";
        cfg = {
            state_dir: dir,
            pid_dir: getenv("BYEDPI_PID_DIR") || dir + "/pid",
            child_pid_dir: getenv("BYEDPI_CHILD_PID_DIR") || dir + "/child-pid",
            log_dir: getenv("BYEDPI_LOG_DIR") || dir + "/log",
            service_init: getenv("BYEDPI_SERVICE_INIT") || "/etc/init.d/byedpi",
            binary: getenv("BYEDPI_BIN") || "/usr/bin/ciadpi",
            binary_name: "ciadpi",
            package_name: kind,
            strategy_option: "byedpi_cmd_opts",
            default_strategy: getenv("BYEDPI_DEFAULT_CMD_OPTS") || "-o 2 --auto=t,r,a,s -d 2",
            respawn_delay: getenv("BYEDPI_RESPAWN_DELAY") || "5"
        };
        cfg.provider_bin = cfg.binary;
    }
    else {
        let p = kind == "zapret" ? require("providers.zapret.common") : require("providers.zapret2.common");
        cfg = p.config({ lib_dir: request.lib });
        delete cfg.validator;
    }
    if (request.sections) {
        cfg.settings = uci.get_all(name, "settings") || {};
        cfg.sections = uci.section_objects(name, "section");
        if (!bye && fs.stat("/etc/config/" + cfg.config_name))
            cfg.standalone = uci.exists(cfg.config_name + ".config");
    }
    return cfg;
}

let request = json(fs.readfile("/proc/self/fd/0"));
if (ARGV[0] == "settings")
    common.write_json(snapshot(request));
else if (ARGV[0] == "provider")
    common.write_json(provider_inputs(request));
else if (ARGV[0] == "subscriptions")
    common.write_json(subscription_inputs(request));
else if (ARGV[0] == "service-template")
    common.write_json(require("singbox.managed_service").text());
else if (ARGV[0] == "network")
    common.write_json(network(request));
else
    exit(2);
