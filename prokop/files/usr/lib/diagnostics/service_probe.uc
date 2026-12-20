#!/usr/bin/env ucode

// Service check from the router (#27): a few ready targets per service,
// each with a public path, a method, the HTTP codes that confirm the
// service and a size limit. A request to the root of a host only shows
// that something answers; an API without a key answers 401, a public
// image of the same CDN 200, and a region block 403.
//
// For each target: the router's DNS answer (FakeIP or a real address), TCP
// and TLS, the HTTP code and whether it is one of the expected codes, the
// exit chain observed in sing-box for this very request or "unknown" when
// the connections do not single it out (diagnostics/observed_probe.uc),
// and the same request over QUIC, "unavailable" without HTTP/3 in curl.
// No key or cookie is sent, the selector is not touched and the
// kill-switch is not bypassed: the request takes the router's own route.
//
// Usage: service_probe.uc list | run <profile>

if (!sourcepath(1))
    require("core.common").rust_dispatch("diagnostics/service_probe", sourcepath(), ARGV);

let fs = require("fs");
let ip = require("core.ip");
let resolver = require("routing.resolve");
let probe = require("diagnostics.observed_probe");

const HEAD = "HEAD";
const GET = "GET";
// Redirects a landing page may answer with; a 403 or 451 is not one.
const LANDING = [ 200, 301, 302, 303, 307, 308 ];

// The first public YouTube video's thumbnail: a small public image of the
// video CDN that needs no account.
const PROFILES = {
    youtube: {
        label: "YouTube",
        targets: [
            { id: "site", host: "www.youtube.com", path: "/", method: HEAD, expect: LANDING },
            { id: "thumbnail", host: "i.ytimg.com", path: "/vi/jNQXAC9IVRw/default.jpg", method: GET, expect: [ 200 ], max_bytes: 65536 },
            { id: "api", host: "youtubei.googleapis.com", path: "/generate_204", method: HEAD, expect: [ 204 ] }
        ]
    },
    openai: {
        label: "OpenAI",
        targets: [
            // Without a key the API answers 401: it is reachable up to the
            // authorization. 403 is the region block. The chat site is
            // left out: its bot protection answers a plain request with
            // 403 also where it opens in a browser.
            { id: "api", host: "api.openai.com", path: "/v1/models", method: GET, expect: [ 401 ], max_bytes: 16384 }
        ]
    }
};

function value(v) { return v == null ? "" : "" + v; }
function quote(v) { return "'" + replace(value(v), /'/g, "'\\''") + "'"; }
function command(args) { return join(" ", map(args, quote)); }

// stdout of a command; stderr never reaches the result.
function capture(args) {
    let pipe = fs.popen(command(args) + " 2>/dev/null", "r");
    if (!pipe) return "";
    let data = pipe.read("all");
    pipe.close();
    return value(data);
}

function first_address(text) {
    for (let line in split(value(text), "\n")) {
        line = trim(line);
        if (ip.valid_ip(line)) return line;
    }
    return "";
}

function resolve(host) {
    let address = first_address(capture([ "dig", "+short", "+time=2", "+tries=1", host, "A" ]));
    if (address == "")
        address = first_address(capture([ "dig", "+short", "+time=2", "+tries=1", host, "AAAA" ]));
    return address;
}

// ok: the expected code; warning: another code after a working TLS
// handshake (the code is shown); failed: no answer, with where it stopped.
function target_verdict(dns, https) {
    if (!dns.address) return "dns_failed";
    if (https.status == "unavailable") return "unavailable";
    if (https.match == "expected") return "ok";
    if (https.match == "unexpected") return "unexpected_code";
    return https.failure || "failed";
}

const SEVERITY = { ok: 0, unavailable: 1, unexpected_code: 2 };
function severity(verdict) { return SEVERITY[verdict] ?? 3; }

function run_target(target, run_request) {
    let dns = { address: null, kind: null, provenance: "unknown" };
    let address = resolve(target.host);
    if (address != "")
        dns = { address, kind: resolver.is_fakeip(address) ? "FakeIP" : "IP", provenance: "observed" };
    let request = { path: target.path, method: target.method, expect: target.expect, max_bytes: target.max_bytes };
    let https = dns.address ? run_request(target.host, address, false, request) : { status: "not_checked" };
    let quic = dns.address ? run_request(target.host, address, true, request) : { status: "not_checked" };
    return {
        id: target.id, host: target.host, path: target.path, method: target.method,
        expect: target.expect, dns, https, quic, verdict: target_verdict(dns, https)
    };
}

function run(profile_id, run_request) {
    let profile = PROFILES[value(profile_id)];
    if (profile == null) return { error: "unknown_profile" };
    run_request = run_request || ((host, address, quic, request) => probe.request(host, address, quic, capture, request));
    let targets = map(profile.targets, t => run_target(t, run_request));
    let verdict = "ok";
    for (let t in targets)
        if (severity(t.verdict) > severity(verdict)) verdict = t.verdict == "unavailable" || t.verdict == "unexpected_code" ? t.verdict : "failed";
    return { profile: profile_id, label: profile.label, origin: "router", targets, verdict };
}

function list() {
    let result = [];
    for (let id in sort(keys(PROFILES)))
        push(result, { id, label: PROFILES[id].label,
            targets: map(PROFILES[id].targets, t => ({ id: t.id, host: t.host, path: t.path, method: t.method, expect: t.expect })) });
    return result;
}

if (sourcepath(1) != null && sourcepath(1) != "")
    return { run, list, target_verdict, PROFILES };

let mode = value(ARGV[0]);
if (mode == "list") {
    print(sprintf("%J\n", { profiles: list() }));
    exit(0);
}
if (mode == "run") {
    let result = run(ARGV[1]);
    print(sprintf("%J\n", result));
    exit(result.error != null ? 1 : 0);
}
warn("Usage: diagnostics/service_probe.uc list | run <profile>\n");
exit(1);
