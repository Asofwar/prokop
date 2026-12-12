#!/usr/bin/env ucode

// First-party names for Claude Code and Codex, including sign-in and file
// delivery. Never add shared providers (SSO, GitHub, npm, Cloudflare, ...)
// here: this setting affects every client of the router.
// https://code.claude.com/docs/en/network-config
// https://help.openai.com/en/articles/9247338
let common = require("core.common");
let connections = require("config.connections");
let conditions = require("routing.rule_conditions");

const CLAUDE = [ "anthropic.com", "claude.ai", "claude.com", "claudeusercontent.com" ];
const CODEX = [ "openai.com", "chatgpt.com", "oaistatic.com", "oaiusercontent.com", "oaistatsig.com", "cdn.openaimerge.com" ];

function profile(section) {
    return common.option(section, "ai_privacy", "");
}

function domains(section) {
    switch (profile(section)) {
    case "claude": return CLAUDE;
    case "codex": return CODEX;
    case "both": return [ ...CLAUDE, ...CODEX ];
    }
    return [];
}

// dns/apply.uc keeps conditional forwarders. Those and local address
// overrides take precedence over sing-box, including more specific names
// and parent domains. Never edit the administrator's DHCP configuration
// to remove them. Accept unrelated LAN zones and ordinary upstreams.
function dnsmasq_error(fixture, protected_names) {
    let dnsmasq = fixture == null ? require("core.uci").get_all("dhcp", "@dnsmasq[0]")
        : common.object_or_empty(fixture.dhcp_dnsmasq);
    if (dnsmasq == null || trim(common.option(dnsmasq, "port", "53")) != "53")
        return "AI privacy requires the router's dnsmasq on port 53 for client DNS interception.";
    let serversfile = common.option(dnsmasq, "serversfile");
    if (serversfile != "" && serversfile != (getenv("KILLSWITCH_STATE_DIR") || "/etc/prokop/killswitch") + "/dnsmasq.servers")
        return "AI privacy requires the kill-switch DNS list. Another dnsmasq serversfile is already configured.";
    for (let key in [ "server", "prokop_server", "address", "local" ]) {
        for (let entry in common.list_option(dnsmasq, key)) {
            let parts = split(lc(trim(entry)), "/");
            if (parts[0] != "")
                continue;
            for (let i = 1; i + 1 < length(parts); i++) {
                let zone = replace(parts[i], /^\*\.?|^\.|\.$/g, "");
                for (let name in protected_names)
                    if (zone == "#" || parts[i] == "*" || zone == name ||
                        (substr(parts[i], 0, 1) == "*" && substr(name, -length(zone)) == zone) ||
                        substr(zone, -length(name) - 1) == "." + name ||
                        substr(name, -length(zone) - 1) == "." + zone)
                        return "AI privacy conflicts with a dnsmasq " + key + " override for " + name + ". Remove the override or choose another profile.";
            }
        }
    }
    return null;
}

// The profile is a complete destination condition, separate from the
// user's lists. Never silently widen a device/port filter or supersede a
// higher-priority user rule, including a block or a DNS override.
function validation_error(settings, sections, fixture) {
    let previous = "";
    let assigned = {};
    for (let section in sections) {
        if (!common.section_enabled(section))
            continue;
        let name = common.option(section, ".name", "");
        let mode = profile(section);
        if (mode == "" || mode == "off") {
            previous = name;
            continue;
        }
        let label = "AI privacy in rule '" + name + "' ";
        let suffixes = domains(section);
        if (!length(suffixes))
            return label + "requires ai_privacy=claude, codex, both or off.";
        if (!connections.is_connections_action(common.option(section, "action")))
            return label + "requires a connection rule.";
        if (previous != "")
            return label + "must precede ordinary rules. Move it above '" + previous + "' and the other unprotected rules.";
        for (let suffix in suffixes) {
            if (assigned[suffix] != null)
                return label + "overlaps the profile of rule '" + assigned[suffix] + "'. Choose one rule per service.";
            assigned[suffix] = name;
        }
        if (!common.bool_option(section, "kill_switch"))
            return label + "requires the VPN kill-switch.";
        if (common.bool_option(settings, "dont_touch_dhcp") ||
            !connections.client_dns_intercept_enabled(settings, sections))
            return label + "requires Prokop to manage dnsmasq and Intercept client DNS set to Auto or On.";
        if (trim(common.option(settings, "dns_client_subnet")) != "")
            return label + "requires an empty EDNS Client Subnet.";
        if (common.bool_option(section, "resolve_real_ip_for_routing"))
            return label + "requires Resolve real IP to be off.";
        if (length(connections.interfaces(section)))
            return label + "requires remote proxies only. Remove interface connections.";
        for (let key in [ "source_ip_cidr", "excluded_source_ip_cidr" ])
            if (length(conditions.legacy_condition_values(section, key)))
                return label + "applies to all devices. Remove device filters or use a separate rule.";
        if (trim(common.option(section, "ports")) != "" || trim(common.option(section, "ports_text")) != "")
            return label + "applies to all ports. Remove port filters or use a separate rule.";
    }
    let protected_names = keys(assigned);
    return length(protected_names) ? dnsmasq_error(fixture, protected_names) : null;
}

return { domains, validation_error };
