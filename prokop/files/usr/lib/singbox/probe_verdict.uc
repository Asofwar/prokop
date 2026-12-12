// The verdict of one HTTP(S) request through a probe path (issue #8 node
// probe, issue #10 application checks): success, failure of the node, or
// inconclusive when the check itself could not run. Shared by
// singbox/node_probe.uc, singbox/priority.uc and singbox/pin_guard.uc so
// that every check judges a request the same way.

let common = require("core.common");

let as_string = common.as_string;
let shell_quote = common.shell_quote;

const DEFAULT_URL = "https://www.gstatic.com/generate_204";
const DEFAULT_EXPECT = "2xx";
const MIN_BYTES_LIMIT = 1073741824;

// An expected status: a code (204) or a class with x for any digit (2xx).
function valid_expect(expect) {
    return match(as_string(expect), /^[1-5][0-9x][0-9x]$/) != null;
}

function valid_url(url) {
    return match(as_string(url), /^https?:\/\/[^[:space:]]+$/) != null;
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

// One request through the proxy, judged: { status, reason, http_code, ... }.
function request(fs, proxy, url, expect, min_bytes, max_time, max_bytes) {
    let limits = max_bytes ? [ "--max-filesize", as_string(max_bytes), "--range", "0-" + (max_bytes - 1) ] : [];
    let command = join(" ", map([ "curl", "-q", "--globoff", "--noproxy", "", ...limits, "-sS", "-o", "/dev/null",
        "-w", "%{http_code} %{size_download} %{time_total}",
        "--max-time", as_string(max_time),
        "-x", proxy, url ], shell_quote));
    let pipe = fs.popen(command + " 2>/dev/null", "r");
    if (pipe == null)
        return classify(127, "", expect, min_bytes);
    let output = as_string(pipe.read("all") || "");
    let status = pipe.close();
    return classify(type(status) == "int" ? status : 127, output, expect, min_bytes);
}

// Issue #10: the application check of a rule as its UCI options give it
// (app_check observe|enforce, app_check_url, app_check_expect,
// app_check_min_bytes, app_check_max_time), or null when it is off or
// its options cannot make a valid check. read(name, fallback) reads an
// option of the rule.
const APP_CHECK_MAX_TIME_DEFAULT = 15;
const APP_CHECK_MAX_TIME_LIMIT = 120;

function bounded(value, fallback, low, high) {
    value = trim(as_string(value));
    if (value == "")
        return fallback;
    if (match(value, /^[0-9]+$/) == null)
        return null;
    value = int(value, 10);
    return value < low || value > high ? null : value;
}

function app_check_profile(section_name, read) {
    let mode = lc(trim(as_string(read("app_check", "off"))));
    if (mode != "observe" && mode != "enforce")
        return null;
    let url = trim(as_string(read("app_check_url", "")));
    let expect = lc(trim(as_string(read("app_check_expect", "")))) || DEFAULT_EXPECT;
    let min_bytes = bounded(read("app_check_min_bytes", ""), 0, 0, MIN_BYTES_LIMIT);
    let max_time = bounded(read("app_check_max_time", ""), APP_CHECK_MAX_TIME_DEFAULT, 1, APP_CHECK_MAX_TIME_LIMIT);
    if (!valid_url(url) || !valid_expect(expect) || min_bytes == null || max_time == null)
        return null;
    let profile = { section: as_string(section_name), mode, url, expect, min_bytes, max_time };
    if (as_string(read("app_check_stable", "0")) == "1") {
        let limits = {
            failures: [ 3, 2, 10 ], recovery: [ 2, 1, 10 ], interval: [ 180, 30, 3600 ],
            hold: [ 300, 0, 86400 ], quarantine: [ 300, 30, 86400 ],
            switches: [ 3, 1, 60 ], max_bytes: [ 1048576, 1, 67108864 ]
        };
        let stable = {};
        for (let key, range in limits) {
            stable[key] = bounded(read("app_check_" + key, ""), ...range);
            if (stable[key] == null) return null;
        }
        if (min_bytes > stable.max_bytes) return null;
        profile.stable = stable;
    }
    return profile;
}

// The profile as a worker reads it back from the section cache, or null.
function normalize_app_check(value) {
    if (type(value) != "object")
        return null;
    return app_check_profile(value.section, (name, fallback) => {
        if (name == "app_check_stable") return type(value.stable) == "object" ? "1" : "0";
        let key = {
            app_check: "mode", app_check_url: "url", app_check_expect: "expect",
            app_check_min_bytes: "min_bytes", app_check_max_time: "max_time"
        }[name];
        if (key == null) return value.stable[substr(name, 10)];
        return value[key] == null ? fallback : as_string(value[key]);
    });
}

return {
    DEFAULT_URL,
    DEFAULT_EXPECT,
    MIN_BYTES_LIMIT,
    APP_CHECK_MAX_TIME_LIMIT,
    valid_expect,
    valid_url,
    status_matches,
    classify,
    request,
    app_check_profile,
    normalize_app_check
};
