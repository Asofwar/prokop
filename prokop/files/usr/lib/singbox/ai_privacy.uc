#!/usr/bin/env ucode

let common = require("core.common");
let profiles = require("config.ai_privacy");
let constants = require("singbox.constants");

// Check the actual selector graph after subscriptions and group filters
// have been expanded. An inactive alternative can be selected later, even
// from the dashboard. Fail closed on cycles, missing references and types
// whose ability to carry a hostname to a remote proxy is unknown.
const PROXY_TYPES = [
    "vless", "vmess", "trojan", "shadowsocks", "socks", "http",
    "hysteria", "hysteria2", "tuic", "anytls", "naive"
];

function supported_node(node) {
    if (node.type == "selector" || node.type == "urltest") {
        // Only explicit members can be audited. Prokop's own subscription
        // providers are constructed later from the checked member list.
        let members = common.array_or_empty(node.outbounds);
        return length(members) > 0 && (!node.default || index(members, node.default) >= 0) &&
            node.providers == null && !node.use_all_providers;
    }
    return index(PROXY_TYPES, node.type) >= 0 && !!node.server &&
        (node.type != "socks" || index([ "5", "4a" ], common.option(node, "version", "5")) >= 0);
}

function proxy_only(tag, by_tag, checked, depth) {
    if (checked[tag] != null)
        return checked[tag];
    let node = by_tag[tag];
    if (!node || depth > 64 || !supported_node(node))
        return false;
    checked[tag] = false;
    for (let member in common.array_or_empty(node.outbounds))
        if (!proxy_only(member, by_tag, checked, depth + 1))
            return false;
    if (node.detour && !proxy_only(node.detour, by_tag, checked, depth + 1))
        return false;
    checked[tag] = true;
    return true;
}

function outbound_error(sections, outbounds) {
    let by_tag = null;
    let checked = {};
    for (let section in sections) {
        if (!length(profiles.domains(section)) || section.action == "block")
            continue;
        if (by_tag == null) {
            by_tag = {};
            for (let outbound in outbounds)
                by_tag[outbound.tag] = outbound;
        }
        let name = section[".name"];
        if (!proxy_only(constants.outbound_tag(name), by_tag, checked, 0))
            return "AI privacy in rule '" + name + "' requires proxy-only connections, groups and detours. Check for Direct, SOCKS4, unsupported or missing nodes.";
    }
    return null;
}

function rules(settings, sections, inbound) {
    let dns = [], route = [];
    for (let section in sections) {
        let domain_suffix = profiles.domains(section);
        if (!length(domain_suffix))
            continue;
        // A protected, deferred subscription is represented as a block.
        // Reject cached addresses too, without referring to a missing tag.
        if (section.action != "block") {
            push(dns, {
                action: "route", domain_suffix, query_type: [ "A", "AAAA" ],
                server: constants.FAKEIP_DNS_SERVER_TAG,
                rewrite_ttl: common.int_option(settings, "dns_rewrite_ttl", "60")
            });
            // Keep the final domain route unrestricted: the kill-switch
            // reads its outbound and suffixes for the offline DNS list.
            push(route, { action: "reject", inbound, domain_suffix, network: "udp" });
            push(route, { action: "route", inbound, domain_suffix, outbound: constants.outbound_tag(section[".name"]) });
        }
        else
            push(route, { action: "reject", inbound, domain_suffix });
        // Never pass TXT, SVCB or any other record to the ordinary resolver.
        push(dns, { action: "reject", domain_suffix });
    }
    return { dns, route };
}

return { supported_node, outbound_error, rules };
