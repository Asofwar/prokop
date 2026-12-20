#!/usr/bin/env ucode

let fs = require("fs");
require("core.common").rust_dispatch("diagnostics/route_trace", sourcepath(), ARGV);
let ip = require("core.ip");
let constants = require("core.constants");
let resolver = require("routing.resolve");

const CONFIG_NAME = getenv("PROKOP_CONFIG_NAME") || constants.PROKOP_CONFIG_NAME || "prokop";
const PROKOP_CONFIG = getenv("PROKOP_CONFIG") || "/etc/config/" + CONFIG_NAME;

function value(v) { return v == null ? "" : "" + v; }
function quote(v) { return "'" + replace(value(v), /'/g, "'\\''") + "'"; }
function command(args) {
    let parts = [];
    for (let arg in args) push(parts, quote(arg));
    return join(" ", parts);
}
function capture(args) {
    // stderr (e.g. "RTNETLINK answers: Network unreachable") is not part of the result.
    let pipe = fs.popen(command(args) + " 2>/dev/null", "r");
    if (!pipe) return "";
    let data = pipe.read("all");
    return pipe.close() == 0 && data != null ? data : "";
}
// A top-level label: letters, digits and hyphens with at least one letter
// (.i2p, punycode xn--p1ai), never all digits, which would be an address.
function valid_tld(v) {
    return match(v, /^[A-Za-z0-9-]{2,63}$/) != null && match(v, /[A-Za-z]/) != null;
}
function valid_domain(v) {
    if (length(v) > 253 || match(v, /^[A-Za-z0-9.-]+$/) == null)
        return false;
    let labels = split(v, ".");
    if (length(labels) < 2 || !valid_tld(labels[length(labels) - 1]))
        return false;
    for (let label in labels)
        if (length(label) < 1 || length(label) > 63 ||
            match(label, /^[A-Za-z0-9]/) == null || match(label, /[A-Za-z0-9]$/) == null)
            return false;
    return true;
}
function valid_target(v) {
    return length(v) <= 253 && (ip.valid_ip(v) || valid_domain(v));
}
function valid_port(v) {
    return v == "" || (match(v, /^[0-9]{1,5}$/) != null && int(v) >= 1 && int(v) <= 65535);
}
function parse_address(text) {
    for (let line in split(text, "\n")) {
        line = trim(line);
        if (ip.valid_ip(line)) return line;
    }
    return "";
}
function route_interface(text) {
    let matched = match(" " + text, /[ \t]dev[ \t]+([A-Za-z0-9_.:-]+)/);
    return matched != null && length(matched[1]) <= 32 ? matched[1] : "";
}
// The Prokop rule, action, outbound and DPI strategy the generated sing-box
// config assigns to this connection (routing/resolve.uc). Calculated, not
// observed: Monitoring shows what real connections did.
function config_route(target, address, source, protocol, port) {
    let unknown = (reason, status) => ({
        // status: undecidable | unsupported | unavailable (routing/resolve.uc).
        rule: { value: null, provenance: "unknown", reason, status: status || "unavailable" },
        action: { value: null, provenance: "unknown" },
        outbound: { value: null, provenance: "unknown" },
        dpi: { value: null, provenance: "unknown" }
    });
    let text = fs.readfile(PROKOP_CONFIG);
    if (text == null) return unknown("config_unavailable", "unavailable");
    let sections = resolver.parse_config(text);
    let literal = ip.valid_ip(target);
    let r = resolver.resolve(resolver.load_json(resolver.singbox_config_path(sections)), sections,
        resolver.target(literal ? "" : target, literal ? target : address,
            { fakeip: address != "" && resolver.is_fakeip(address), network: protocol, port, source }));
    if (r.status != "decided") return unknown(r.reason, r.status);

    let result = unknown(null);
    let calculated = (v) => ({ value: v, provenance: "simulated" });
    result.outbound = calculated(r.outbound);
    result.action = calculated(r.kind == "outbound" ? "outbound" : r.action);
    if (r.kind == "rule") {
        result.rule = { value: r.label, section: r.section, provenance: "simulated" };
        if (r.dpi != null)
            result.dpi = { value: r.dpi.provider, strategy: r.dpi.strategy,
                strategy_custom: r.dpi.custom, provenance: "configured" };
    }
    else {
        // No Prokop rule of its own: bypass list, block, no rule matched, or
        // an outbound no rule owns.
        result.rule = { value: null, provenance: "simulated",
            reason: r.kind == "direct" ? "no_rule_matched" : r.kind == "outbound" ? "outbound_without_rule" : r.kind };
    }
    return result;
}

function trace(target, source, protocol, port, resolve, route) {
    target = value(target); source = value(source); protocol = value(protocol); port = value(port);
    if (!valid_target(target) || (source != "" && !ip.valid_ip(source)) ||
        index([ "TCP", "UDP" ], protocol) < 0 || !valid_port(port))
        return { error: "invalid_input" };
    let address = ip.valid_ip(target) ? target : parse_address(resolve(target));
    let interface_name = address == "" ? "" : route(address);
    let routed = config_route(target, address, source, protocol, port);
    return {
        // A source address narrows source-scoped rules (source_ip_cidr).
        target: { value: target, source, source_applied: source != "", protocol, port, provenance: "simulated" },
        dns: { address: address || null, provenance: !address ? "unknown" : ip.valid_ip(target) ? "simulated" : "observed" },
        rule: routed.rule,
        action: routed.action,
        outbound: routed.outbound,
        dpi: routed.dpi,
        interface: { value: interface_name || null, provenance: interface_name ? "observed" : "unknown", context: "router" },
        runtime: { value: null, provenance: "unknown" }
    };
}

let mode = ARGV[0] || "";
let target = value(ARGV[1]);
let source = value(ARGV[2]);
let protocol = value(ARGV[3]);
let port = value(ARGV[4]);
if (mode == "probe") {
    protocol = "TCP";
    port = "443";
    if (!valid_domain(target)) { print('{"error":"invalid_domain"}\n'); exit(1); }
}
let result = trace(target, source, protocol, port,
    function(host) {
        if (mode == "fixture") return value(ARGV[5]);
        let a = capture([ "dig", "+short", "+time=2", "+tries=1", host, "A" ]);
        return a != "" ? a : capture([ "dig", "+short", "+time=2", "+tries=1", host, "AAAA" ]);
    },
    function(address) {
        if (mode == "fixture") return route_interface(value(ARGV[6]));
        return route_interface(capture([ "ip", ip.valid_ipv6(address) ? "-6" : "-4", "route", "get", address ]));
    });
if (mode == "probe" && !result.error) {
    let address = result.dns.address;
    if (!address) result.error = "dns_failed";
    else {
        let probe = require("diagnostics.observed_probe");
        result.dns.kind = resolver.is_fakeip(address) ? "FakeIP" : "IP";
        result.https = probe.request(target, address, false, capture);
        result.quic = probe.request(target, address, true, capture);
    }
}
print(sprintf("%J\n", result));
exit(result.error != null ? 1 : 0);
