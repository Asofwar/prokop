// Native DNS keeps public addresses. dnsmasq maps replies to nft sets;
// the same section identity must survive reordering and deferred outbounds.
let common = require("core.common");
let connections = require("config.connections");

function enabled(section) {
    return section.dns_mode == "native" && common.bool_option(section, "enabled", true);
}

function port(section) {
    let name = section[".name"], hash = 0;
    for (let i = 0; i < length(name); i++)
        hash = (hash * 31 + ord(substr(name, i, 1))) % 10000;
    return 20000 + hash;
}

function set_name(section, family) {
    return "prokop_native_" + port(section) + "_" + family;
}

const GUARD = "ProkopNativeGuard";
const DNS_LISTEN = "127.0.0.44";
const DNS_UPSTREAM = "127.0.0.43";

function protected_rule(section) {
    return enabled(section) && common.bool_option(section, "kill_switch", false);
}

// Protected rules stay in sing-box: a packet reaching forward has missed
// the protected proxy. A single unprotected point-to-point interface
// can forward LAN packets in the kernel.
function tunnel(section) {
    if (!enabled(section) || protected_rule(section) || common.bool_option(section, "outbound_detour_enabled", false))
        return null;
    let devices = connections.interfaces(section);
    if (length(devices) != 1 || length(connections.connection_urls(section)) ||
        length(connections.subscription_urls(section)) || length(connections.outbound_jsons(section)) ||
        length(connections.urltests(section)) || length(connections.priority_groups(section)))
        return null;
    let dev = devices[0];
    if (!match(dev, /^[a-zA-Z0-9_][a-zA-Z0-9_.-]{0,14}$/))
        return null;
    let id = 0;
    for (let i = 0; i < length(dev); i++)
        id = (id * 31 + ord(substr(dev, i, 1))) % 65536;
    return { dev, table: 100000 + id, mark: sprintf("0x%08x", 0x10000000 + id) };
}

function signature(sections) {
    let rows = [];
    for (let section in sections)
        if (enabled(section))
            push(rows, [ section[".name"], protected_rule(section) ]);
    return length(rows) ? sprintf("%J", rows) : "";
}

function nft_signature(section) {
    return signature([ section ]) + sprintf("%J", tunnel(section));
}

function validation_error(settings, sections) {
    let ports = {}, tables = {};
    for (let section in sections) {
        if (!common.bool_option(section, "enabled", true))
            continue;
        let mode = common.option(section, "dns_mode", "fakeip");
        if (mode == "fakeip")
            continue;
        let error = "Native DNS (" + section[".name"] + "): ";
        if (mode != "native" || !connections.is_connections_action(section.action))
            return error + "choose FakeIP or use a Connection rule.";
        if (common.bool_option(settings, "dont_touch_dhcp", false))
            return error + "requires Prokop-managed dnsmasq.";
        if (length(require("config.ai_privacy").domains(section)))
            return error + "the privacy profile requires FakeIP.";
        for (let key in [ "ports", "ports_text" ])
            if (common.option(section, key, "") != "")
                return error + "port filters require FakeIP.";
        let via = tunnel(section);
        if (via && tables[via.table] && tables[via.table] != via.dev)
            return error + "interface routing table collision.";
        if (via)
            tables[via.table] = via.dev;
        let p = port(section);
        if (ports[p])
            return error + "same local port as " + ports[p] + ". Rename one rule.";
        ports[p] = section[".name"];
    }
    return null;
}

return { enabled, tunnel, port, set_name, protected_rule, GUARD, DNS_LISTEN, DNS_UPSTREAM, signature, nft_signature, validation_error };
