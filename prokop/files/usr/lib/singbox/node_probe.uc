#!/usr/bin/env ucode
// Issue #8: a request through a chosen node of a proxy rule, while the
// rule's own selector, its connections and UCI stay as they are.
//
// Opt-in per rule (option node_probe, off by default). The generator then
// adds a probe selector "<rule>-out-probe" holding every node of the rule and
// a mixed inbound on the loopback address routed to it, the way a Priority
// group checks payload (C15, singbox/generator.uc); the section cache names
// { section, tag, inbound, port }. Pointing the probe selector at a node
// moves no other traffic: only what enters the probe inbound uses it. The
// selector carries the "auto" mark, so it is never saved as the user's
// choice (C4), and the stop capture leaves "-out-probe" selectors alone
// (service/lifecycle.uc).
//
// The pool is the running one: the nodes the probe selector holds in the
// Clash API, so a node that left the rule's subscription cannot be chosen.
//
// One request at a time per rule, held by a lease with a deadline:
//   lease <rule> <node> [seconds]   points the probe selector at the node and
//       answers the proxy address; the caller runs its own request through
//       it (a Telegram upload, for example) and releases the lease. A
//       watchdog closes the probe's connections and drops the lease at the
//       deadline, so a hung transfer ends there.
//   release <rule> [lease]          closes the probe's connections and drops
//       the lease now.
//   check <rule> <node> [url] [expect] [min_bytes] [max_time]
//       one HTTP(S) request under its own lease; its "status" is
//         success       the expected HTTP status and at least min_bytes,
//         failure       the node failed it (status, short body, timeout,
//                       TLS or transfer error),
//         inconclusive  the check itself could not run (no probe for the
//                       rule, Clash API, another lease, the probe inbound,
//                       curl); it says nothing of the node.
//       Exit status 0, 1 and 2 in that order.
//   list [rule]                     the rules with a probe, their pool and
//       the lease that holds each.

let fs = require("fs");
let common = require("core.common");

let as_string = common.as_string;
let read_json_file = common.read_json_file;
let write_json = common.write_json;
let array_or_empty = common.array_or_empty;
let object_or_empty = common.object_or_empty;
let shell_quote = common.shell_quote;

const LIB_DIR = getenv("PROKOP_LIB") || "/usr/lib/prokop";
const RUNTIME_STATE_DIR = getenv("PROKOP_RUNTIME_STATE_DIR") || "/var/run/prokop";
const SECTION_CACHE_DIR = getenv("PROKOP_SECTION_CACHE_DIR") || RUNTIME_STATE_DIR + "/section-cache";
const LEASE_DIR = getenv("PROKOP_NODE_PROBE_LEASE_DIR") || RUNTIME_STATE_DIR + "/node-probe";
const NODE_PROBE_UC = getenv("PROKOP_NODE_PROBE_UC") || LIB_DIR + "/singbox/node_probe.uc";
const DIAGNOSTICS_UC = getenv("PROKOP_DIAGNOSTICS_UC") || LIB_DIR + "/diagnostics/runtime.uc";
const SERVICE_ADDRESS = getenv("SB_SERVICE_MIXED_INBOUND_ADDRESS") || "127.0.0.1";

const DEFAULT_URL = "https://www.gstatic.com/generate_204";
const DEFAULT_EXPECT = "2xx";
const DEFAULT_MAX_TIME = 20;
const MAX_TIME_LIMIT = 300;
const DEFAULT_LEASE_SECONDS = 60;
const LEASE_SECONDS_LIMIT = 600;
// A lease directory without its record is one being written; past this age
// its writer is gone.
const LEASE_SETUP_SECONDS = 30;

const EXIT_SUCCESS = 0;
const EXIT_FAILURE = 1;
const EXIT_INCONCLUSIVE = 2;

function now_seconds() {
    return int(clock(true)[0]);
}

function log_message(message, level) {
    system(join(" ", map([ "logger", "-t", "prokop", "[" + as_string(level || "info") + "] node probe: " + as_string(message) ],
        shell_quote)) + " >/dev/null 2>&1");
}

function valid_section_name(name) {
    return match(as_string(name), /^[A-Za-z0-9_]+$/) != null;
}

function bounded_int(value, fallback, low, high) {
    value = trim(as_string(value));
    if (value == "")
        return fallback;
    if (match(value, /^[0-9]+$/) == null)
        return null;
    value = int(value, 10);
    return value < low || value > high ? null : value;
}

// The Clash API through the diagnostics module: { ok, value }.
function clash(args) {
    let command = join(" ", map([ "ucode", "-L", LIB_DIR, DIAGNOSTICS_UC, "clash-api", ...args ], shell_quote));
    let pipe = fs.popen(command + " 2>/dev/null", "r");
    if (pipe == null)
        return { ok: false, value: null };
    let output = as_string(pipe.read("all") || "");
    let status = pipe.close();
    let value = null;
    try {
        value = json(output);
    }
    catch (e) {
        value = null;
    }
    return { ok: status == 0, value };
}

// The probes of the running generation, by rule.
function probes() {
    let result = {};
    for (let path in (fs.glob(SECTION_CACHE_DIR + "/*.json") || [])) {
        let probe = object_or_empty(object_or_empty(read_json_file(path)).nodeProbe);
        let section = as_string(probe.section);
        let port = int(probe.port || 0);
        if (valid_section_name(section) && as_string(probe.tag) != "" && port > 0 && port < 65536)
            result[section] = { section, tag: as_string(probe.tag), inbound: as_string(probe.inbound), port };
    }
    return result;
}

function proxy_address(probe) {
    return "http://" + SERVICE_ADDRESS + ":" + probe.port;
}

// The nodes the probe selector holds in the running sing-box, or null.
function running_pool(probe, proxies) {
    let selector = object_or_empty(object_or_empty(proxies)[probe.tag]);
    if (lc(as_string(selector.type)) != "selector" || type(selector.all) != "array")
        return null;
    return filter(map(selector.all, as_string), (tag) => tag != "");
}

function get_proxies() {
    let answer = clash([ "get_proxies" ]);
    return answer.ok && type(answer.value) == "object" && type(answer.value.proxies) == "object"
        ? answer.value.proxies : null;
}

// Leases. One directory per rule, made with mkdir (atomic), holding
// lease.json: { id, section, node, tag, expires } with expires on the
// monotonic clock.

function lease_path(section) {
    return LEASE_DIR + "/" + section;
}

function read_lease(section) {
    return read_json_file(lease_path(section) + "/lease.json");
}

function remove_lease_dir(dir) {
    for (let name in (fs.lsdir(dir) || []))
        fs.unlink(dir + "/" + name);
    return fs.rmdir(dir);
}

function new_lease_id() {
    let fh = fs.open("/dev/urandom", "r");
    let bytes = fh != null ? fh.read(8) : null;
    if (fh != null)
        fh.close();
    if (type(bytes) == "string" && length(bytes) == 8)
        return hexenc(bytes);
    let stamp = clock(true);
    return sprintf("%x%x", stamp[0], stamp[1]);
}

// A lease nobody holds any more: past its deadline, or a directory left
// without its record.
function lease_stale(section) {
    let lease = read_lease(section);
    if (type(lease) == "object")
        return int(lease.expires || 0) <= now_seconds();
    let stat = fs.stat(lease_path(section));
    return stat == null || time() - int(stat.mtime || 0) > LEASE_SETUP_SECONDS;
}

function ensure_lease_root() {
    let parent = fs.dirname(LEASE_DIR);
    if (fs.stat(parent) == null && !fs.mkdir(parent, 0700))
        return false;
    if (fs.stat(LEASE_DIR) == null && !fs.mkdir(LEASE_DIR, 0700) && fs.stat(LEASE_DIR) == null)
        return false;
    return true;
}

// { lease } or { error }.
function acquire_lease(probe, node, seconds) {
    if (!ensure_lease_root())
        return { error: "lease_unavailable" };
    let dir = lease_path(probe.section);
    if (!fs.mkdir(dir, 0700)) {
        if (!lease_stale(probe.section))
            return { error: "busy" };
        // Take a stale lease over: rename it aside first, so two takers
        // cannot both remove it and both make a fresh one.
        let aside = dir + ".stale." + new_lease_id();
        if (!fs.rename(dir, aside))
            return { error: "busy" };
        remove_lease_dir(aside);
        if (!fs.mkdir(dir, 0700))
            return { error: "busy" };
    }
    let lease = { id: new_lease_id(), section: probe.section, node, tag: probe.tag, expires: now_seconds() + seconds };
    let temporary = dir + "/lease.json.tmp";
    if (!fs.writefile(temporary, sprintf("%J\n", lease)) || !fs.rename(temporary, dir + "/lease.json")) {
        remove_lease_dir(dir);
        return { error: "lease_unavailable" };
    }
    return { lease };
}

// The connections that entered the probe inbound: they go through the probe
// selector, which no other traffic uses.
function probe_connection(connection, probe) {
    connection = object_or_empty(connection);
    if (index(map(array_or_empty(connection.chains), as_string), probe.tag) >= 0)
        return true;
    let inbound = as_string(object_or_empty(connection.metadata).type);
    return probe.inbound != "" && substr(inbound, -length(probe.inbound) - 1) == "/" + probe.inbound;
}

function close_probe_connections(probe) {
    let answer = clash([ "get_connections" ]);
    if (!answer.ok || type(answer.value) != "object")
        return false;
    let closed = true;
    for (let connection in array_or_empty(answer.value.connections))
        if (probe_connection(connection, probe) && as_string(connection.id) != "")
            closed = clash([ "close_connection", as_string(connection.id) ]).ok && closed;
    return closed;
}

// Drops the lease of the rule when it is the one named (any lease when id
// is empty), closing the probe's connections first.
function release_lease(probe, id) {
    let lease = read_lease(probe.section);
    if (type(lease) != "object")
        return fs.stat(lease_path(probe.section)) == null ? "none" : "busy";
    if (as_string(id) != "" && as_string(lease.id) != as_string(id))
        return "other";
    close_probe_connections(probe);
    let aside = lease_path(probe.section) + ".release." + new_lease_id();
    if (fs.rename(lease_path(probe.section), aside))
        remove_lease_dir(aside);
    return "released";
}

function start_watchdog(section, id, seconds) {
    let command = join(" ", map([ "ucode", "-L", LIB_DIR, NODE_PROBE_UC, "expire", section, id, as_string(seconds) ], shell_quote));
    system(command + " >/dev/null 2>&1 1000>&- &");
}

// Points the probe selector at the node and reads it back.
function point_probe(probe, node) {
    if (!clash([ "set_group_proxy", probe.tag, node, "auto" ]).ok)
        return false;
    let proxies = get_proxies();
    return proxies != null && as_string(object_or_empty(proxies[probe.tag]).now) == node;
}

// The probe of a rule and the node, checked against the running pool:
// { probe, pool } or { error }.
function resolve(section, node) {
    section = as_string(section);
    node = as_string(node);
    if (!valid_section_name(section) || node == "")
        return { error: "invalid_input" };
    let probe = probes()[section];
    if (probe == null)
        return { error: "node_probe_not_enabled" };
    let proxies = get_proxies();
    if (proxies == null)
        return { error: "clash_api_unavailable" };
    let pool = running_pool(probe, proxies);
    if (pool == null)
        return { error: "probe_not_running" };
    if (index(pool, node) < 0)
        return { error: "node_not_in_pool" };
    return { probe, pool };
}

// An expected status: a code (204) or a class with x for any digit (2xx).
function valid_expect(expect) {
    return match(as_string(expect), /^[1-5][0-9x][0-9x]$/) != null;
}

function status_matches(code, expect) {
    code = as_string(code);
    expect = as_string(expect);
    if (length(code) != 3)
        return false;
    for (let i = 0; i < 3; i++)
        if (substr(expect, i, 1) != "x" && substr(expect, i, 1) != substr(code, i, 1))
            return false;
    return true;
}

// The verdict of one curl run through the probe: its exit status and its
// "-w '%{http_code} %{size_download} %{time_total}'" output.
function classify(curl_status, output, expect, min_bytes) {
    curl_status = int(curl_status);
    let fields = split(trim(as_string(output)), " ");
    let result = {
        http_code: as_string(fields[0] || ""),
        bytes: int(fields[1] || 0),
        seconds: length(fields) > 2 ? fields[2] * 1.0 : null,
        curl_exit: curl_status
    };
    if (curl_status == 0) {
        if (!status_matches(result.http_code, expect))
            return { status: "failure", reason: "http_status", ...result };
        if (result.bytes < int(min_bytes))
            return { status: "failure", reason: "short_body", ...result };
        return { status: "success", reason: "", ...result };
    }
    // The probe inbound itself did not answer: sing-box, not the node.
    if (curl_status == 5 || curl_status == 7)
        return { status: "inconclusive", reason: "probe_inbound_unreachable", ...result };
    // curl could not run, or failed on its own side.
    if (curl_status == 126 || curl_status == 127)
        return { status: "inconclusive", reason: "curl_missing", ...result };
    if (index([ 1, 2, 3, 4, 23, 26, 27, 43, 48 ], curl_status) >= 0 || curl_status > 100)
        return { status: "inconclusive", reason: "curl_error", ...result };
    if (curl_status == 28)
        return { status: "failure", reason: "timeout", ...result };
    return { status: "failure", reason: "transfer_failed", ...result };
}

function outcome_exit(outcome) {
    return outcome == "success" ? EXIT_SUCCESS : outcome == "failure" ? EXIT_FAILURE : EXIT_INCONCLUSIVE;
}

function inconclusive(reason, extra) {
    let value = { status: "inconclusive", reason, ...object_or_empty(extra) };
    write_json(value);
    return EXIT_INCONCLUSIVE;
}

function curl_through(probe, url, max_time) {
    let command = join(" ", map([ "curl", "-sS", "-o", "/dev/null",
        "-w", "%{http_code} %{size_download} %{time_total}",
        "--max-time", as_string(max_time),
        "-x", proxy_address(probe), url ], shell_quote));
    let pipe = fs.popen(command + " 2>/dev/null", "r");
    if (pipe == null)
        return { status: 127, output: "" };
    let output = as_string(pipe.read("all") || "");
    let status = pipe.close();
    return { status: type(status) == "int" ? status : 127, output };
}

function check(section, node, url, expect, min_bytes, max_time) {
    url = trim(as_string(url)) || DEFAULT_URL;
    expect = lc(trim(as_string(expect))) || DEFAULT_EXPECT;
    min_bytes = bounded_int(min_bytes, 0, 0, 1073741824);
    max_time = bounded_int(max_time, DEFAULT_MAX_TIME, 1, MAX_TIME_LIMIT);
    if (match(url, /^https?:\/\/[^[:space:]]+$/) == null || !valid_expect(expect) ||
        min_bytes == null || max_time == null)
        return inconclusive("invalid_input");

    let target = resolve(section, node);
    if (target.error != null)
        return inconclusive(target.error, { section: as_string(section), node: as_string(node) });
    let probe = target.probe;
    let acquired = acquire_lease(probe, node, max_time + 10);
    if (acquired.error != null)
        return inconclusive(acquired.error, { section: probe.section, node });

    let verdict = null;
    if (!point_probe(probe, node))
        verdict = { status: "inconclusive", reason: "probe_not_switched" };
    else {
        let run = curl_through(probe, url, max_time);
        verdict = classify(run.status, run.output, expect, min_bytes);
    }
    release_lease(probe, acquired.lease.id);
    write_json({ ...verdict, section: probe.section, node, url, expect, min_bytes });
    return outcome_exit(verdict.status);
}

function lease(section, node, seconds) {
    seconds = bounded_int(seconds, DEFAULT_LEASE_SECONDS, 1, LEASE_SECONDS_LIMIT);
    if (seconds == null) {
        write_json({ success: false, error: "invalid_input" });
        return EXIT_FAILURE;
    }
    let target = resolve(section, node);
    if (target.error != null) {
        write_json({ success: false, error: target.error });
        return EXIT_FAILURE;
    }
    let probe = target.probe;
    let acquired = acquire_lease(probe, node, seconds);
    if (acquired.error != null) {
        write_json({ success: false, error: acquired.error });
        return EXIT_FAILURE;
    }
    if (!point_probe(probe, node)) {
        release_lease(probe, acquired.lease.id);
        write_json({ success: false, error: "probe_not_switched" });
        return EXIT_FAILURE;
    }
    start_watchdog(probe.section, acquired.lease.id, seconds);
    log_message("node " + node + " of rule " + probe.section + " leased for " + seconds + " s");
    write_json({ success: true, section: probe.section, node, proxy: proxy_address(probe),
        lease: acquired.lease.id, expires_in: seconds });
    return EXIT_SUCCESS;
}

function release(section, id) {
    section = as_string(section);
    if (!valid_section_name(section)) {
        write_json({ success: false, error: "invalid_input" });
        return EXIT_FAILURE;
    }
    let probe = probes()[section];
    if (probe == null) {
        // The rule lost its probe (a reload): only the record is left.
        let removed = false;
        if (fs.stat(lease_path(section)) != null) {
            let lease = read_lease(section);
            if (as_string(id) == "" || (type(lease) == "object" && as_string(lease.id) == as_string(id)))
                removed = remove_lease_dir(lease_path(section)) == true;
        }
        write_json({ success: true, released: removed, state: removed ? "released" : "none" });
        return EXIT_SUCCESS;
    }
    let state = release_lease(probe, id);
    write_json({ success: state != "other" && state != "busy", released: state == "released", state });
    return state == "other" || state == "busy" ? EXIT_FAILURE : EXIT_SUCCESS;
}

// The watchdog of a lease: at the deadline it ends what still runs.
function expire(section, id, seconds) {
    sleep(int(seconds) * 1000);
    let probe = probes()[as_string(section)];
    let lease = read_lease(as_string(section));
    if (type(lease) != "object" || as_string(lease.id) != as_string(id))
        return 0;
    if (probe != null) {
        if (release_lease(probe, id) == "released")
            log_message("lease of rule " + section + " ran out; its connections were closed", "warn");
    }
    else
        remove_lease_dir(lease_path(section));
    return 0;
}

function list(section) {
    section = as_string(section);
    let proxies = get_proxies();
    let result = [];
    let all = probes();
    for (let name in sort(keys(all))) {
        if (section != "" && name != section)
            continue;
        let probe = all[name];
        let lease = read_lease(name);
        let held = type(lease) == "object" && int(lease.expires || 0) > now_seconds();
        push(result, {
            section: name,
            proxy: proxy_address(probe),
            nodes: proxies != null ? running_pool(probe, proxies) : null,
            lease: held ? { node: as_string(lease.node), expires_in: int(lease.expires) - now_seconds() } : null
        });
    }
    write_json({ available: proxies != null, probes: result });
    return 0;
}

// Tests: the verdict of a curl result.
function classify_fixture(curl_status, output, expect, min_bytes) {
    write_json(classify(curl_status, output, expect || DEFAULT_EXPECT, int(min_bytes || 0)));
    return 0;
}

let mode = ARGV[0] || "";

if (mode == "list")
    exit(list(ARGV[1]));
else if (mode == "check")
    exit(check(ARGV[1], ARGV[2], ARGV[3], ARGV[4], ARGV[5], ARGV[6]));
else if (mode == "lease")
    exit(lease(ARGV[1], ARGV[2], ARGV[3]));
else if (mode == "release")
    exit(release(ARGV[1], ARGV[2]));
else if (mode == "expire")
    exit(expire(ARGV[1], ARGV[2], ARGV[3]));
else if (mode == "classify-fixture")
    exit(classify_fixture(ARGV[1], ARGV[2], ARGV[3], ARGV[4]));
else {
    warn("Usage: singbox/node_probe.uc <list|check|lease|release> ...\n");
    exit(1);
}
