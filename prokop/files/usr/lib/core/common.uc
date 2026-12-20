#!/usr/bin/env ucode

let fs = require("fs");

function as_string(value) {
    return value == null ? "" : "" + value;
}

function read_json_file(path) {
    let data = fs.readfile(path);
    if (data == null)
        return null;

    try {
        return json(data);
    }
    catch (e) {
        return null;
    }
}

function read_stdin() {
    let input = fs.open("/dev/stdin", "r");
    if (!input)
        return "";
    let data = input.read("all");
    input.close();
    return data == null ? "" : data;
}

function read_stdin_json() {
    let data = read_stdin();
    try {
        return json(data);
    }
    catch (e) {
        return null;
    }
}

function write_json(value) {
    print(sprintf("%J", value), "\n");
}

function write_compact_string_array(values) {
    print("[");
    for (let i = 0; i < length(values); i++) {
        if (i > 0)
            print(",");
        print(sprintf("%J", as_string(values[i])));
    }
    print("]\n");
}

function csv_to_json_array(value) {
    value = as_string(value);
    write_compact_string_array(value == "" ? [] : split(value, ","));
}

function write_json_file(path, value) {
    return fs.writefile(path, sprintf("%J\n", value));
}

// The generated sing-box config and its copies carry every outbound secret
// (UC-037): the file is created 0600, and an existing file is narrowed to
// 0600 before any content is written, whatever the process umask.
function write_private_json_file(path, value) {
    let fh = fs.open(path, "w", 0600);
    if (fh == null)
        return null;
    if (!fs.chmod(path, 0600)) {
        fh.close();
        return null;
    }
    let data = sprintf("%J\n", value);
    let written = fh.write(data);
    if (!fh.close() || written !== length(data) || fs.stat(path)?.size !== written)
        return null;
    return written;
}

function strip_internal_fields(value) {
    if (type(value) == "array") {
        for (let i = 0; i < length(value); i++)
            value[i] = strip_internal_fields(value[i]);
        return value;
    }

    if (type(value) == "object") {
        for (let key in keys(value)) {
            if (substr(key, 0, 2) == "__") {
                delete value[key];
                continue;
            }
            value[key] = strip_internal_fields(value[key]);
        }
    }

    return value;
}

function array_or_empty(value) {
    return type(value) == "array" ? value : [];
}

function object_or_empty(value) {
    return type(value) == "object" ? value : {};
}

function object_key_count(value) {
    return type(value) == "object" ? length(keys(value)) : 0;
}

function option(section, key, fallback) {
    if (fallback == null)
        fallback = "";
    let value = object_or_empty(section)[key];
    if (value == null)
        return fallback;
    if (type(value) == "array")
        return join(" ", value);
    return as_string(value);
}

function list_option(section, key) {
    let value = object_or_empty(section)[key];
    if (value == null)
        return [];
    if (type(value) == "array")
        return value;
    let text = trim(as_string(value));
    return text == "" ? [] : split(text, " ");
}

// The one reading of a UCI boolean: 1, true, yes or on in any letter case
// is on, any other value is off (UC-105). Every reader of a rule's enabled
// flag uses it (section_enabled): the generator, nft, the nfqws and ByeDPI
// runtimes and the resolver count the same enabled rules, so a rule's
// position (route mark, queue, strategy) is the same everywhere.
function bool_value(value) {
    value = lc(as_string(value));
    return value == "1" || value == "true" || value == "yes" || value == "on";
}

function bool_option(section, key, fallback) {
    if (fallback == null)
        fallback = false;
    return bool_value(option(section, key, fallback ? "1" : "0"));
}

// A rule (or any section) is enabled unless its enabled option says off.
function section_enabled(section) {
    return bool_option(section, "enabled", true);
}

// Clash API authentication (UC-035): the one predicate shared by the config
// generator (controller secret), every backend request to the controller, the
// validator and the reload signature. A secret is in effect exactly when this
// value is not empty; YACD and WAN access only change where the controller
// listens.
function clash_api_secret(section) {
    return trim(option(section, "yacd_secret_key", ""));
}

// A strong Clash API secret (D-1 (b)): 256 random bits as hex, or null when
// the random source is unavailable. The source is only overridden by tests.
function random_hex_secret() {
    let fh = fs.open(getenv("PROKOP_SECRET_RANDOM_SOURCE") || "/dev/urandom", "r");
    if (fh == null)
        return null;
    let bytes = fh.read(32);
    fh.close();
    return type(bytes) == "string" && length(bytes) == 32 ? hexenc(bytes) : null;
}

// D-20 (a), UC-095: the Output Network Interface, as the settings page
// shows it: in effect only while enable_output_network_interface is on;
// switched off, sing-box detects the egress interface itself. "" when none
// is in effect.
function output_network_interface(settings) {
    return bool_option(settings, "enable_output_network_interface", false)
        ? option(settings, "output_network_interface", "")
        : "";
}

// D-18 (a), UC-091: automatic list updates and component update checks run
// at most once an hour, whatever interval the configuration holds; an
// update started by hand always runs. A shorter interval stays valid where
// it is stored (the migration and the settings page raise it to 1h).
const AUTOMATIC_UPDATE_MIN_SECONDS = 3600;

// The seconds of a sing-box duration (1d, 12h, 1h30m, 100ms), not rounded;
// null when the value is none.
function duration_seconds(value) {
    let rest = trim(as_string(value));
    if (rest == "")
        return null;
    let units = { ns: 0.000000001, us: 0.000001, ms: 0.001, s: 1, m: 60, h: 3600, d: 86400 };
    let total = 0.0;
    while (rest != "") {
        let matched = match(rest, /^([0-9]+(\.[0-9]+)?)(ns|us|ms|s|m|h|d)/);
        if (!matched)
            return null;
        total += matched[1] * units[matched[3]];
        rest = substr(rest, length(matched[0]));
    }
    return total > 0 ? total : null;
}

// The period, in seconds, of an automatic update configured with an interval
// of `seconds` (null stays null: no valid interval).
function automatic_update_seconds(seconds) {
    if (seconds == null)
        return null;
    return seconds < AUTOMATIC_UPDATE_MIN_SECONDS ? AUTOMATIC_UPDATE_MIN_SECONDS : seconds;
}

// The interval an automatic update runs at, as a duration: `value`, or 1h
// in place of a shorter one. What is not a duration is returned as it is.
function automatic_update_interval(value) {
    let seconds = duration_seconds(value);
    return seconds != null && seconds < AUTOMATIC_UPDATE_MIN_SECONDS ? "1h" : value;
}

function int_option(section, key, fallback) {
    let value = option(section, key, fallback);
    if (match(value, /[^0-9]/))
        return int(fallback, 10);
    return int(value, 10);
}

// One shell word holding exactly the value: single quotes, each embedded
// quote closed, escaped and reopened. In a ucode string literal "'\''" is
// just three quotes, so the backslash itself must be written twice (UC-219).
function shell_quote(value) {
    return "'" + replace(as_string(value), /'/g, "'\\''") + "'";
}

// `sing-box check` of a candidate config runs while the working sing-box
// still serves traffic: a second Go runtime that parses every outbound can
// push a 128-256 MB router into the OOM killer. A soft heap limit and a
// more eager GC keep its peak down (B1); a check that needs more still runs.
function sing_box_check_args(config_path) {
    return [ "env", "GOMEMLIMIT=" + (getenv("PROKOP_SING_BOX_CHECK_GOMEMLIMIT") || "32MiB"),
        "GOGC=" + (getenv("PROKOP_SING_BOX_CHECK_GOGC") || "25"),
        "sing-box", "-c", as_string(config_path), "check" ];
}

// A command line that runs args[0] with exactly these arguments.
function shell_command(args) {
    return join(" ", map(args, shell_quote));
}

// A failed operation always leaves the caller its original input. Paths are
// regular files only. In-memory input never goes into argv, env or a file.
function rust_pipe(command, options, paths, data) {
    let worker = getenv("PROKOP_RUST_CORE") || "/usr/libexec/prokop-core";
    if (substr(worker, 0, 1) != "/" || !fs.access(worker, "x"))
        return null;
    for (let path in paths)
        if (fs.stat(path)?.type != "file")
            return null;

    let args = [ worker, command, ...options, ...paths ];
    if (data == null)
        return fs.popen(shell_command(args) + " 2>/dev/null", "r");

    // Pass the read end to the child. It consumes exactly the announced
    // length before replying, including when data exceeds the pipe buffer.
    if (!fs.pipe)
        return null;
    // Avoid serializing large node or rule arrays when using ucode only.
    if (type(data) == "function")
        data = data();
    let pair = fs.pipe();
    if (!pair)
        return null;
    push(args, "" + length(data));
    let pipe = fs.popen("exec " + shell_command(args) + " 2>/dev/null </proc/self/fd/" + pair[0].fileno(), "r");
    pair[0].close();
    if (!pipe || pipe.read("line") !== "ready\n") {
        pair[1].close();
        if (pipe)
            pipe.close();
        return null;
    }
    let previous = signal("PIPE");
    signal("PIPE", "ignore");
    let written = pair[1].write(data);
    let closed = pair[1].close();
    signal("PIPE", previous);
    if (written !== length(data) || !closed) {
        pipe.close();
        return null;
    }
    return pipe;
}

function rust_result(command, options, paths, data) {
    let pipe = rust_pipe(command, options, paths, data);
    if (!pipe)
        return null;
    let raw = pipe.read("all");
    if (pipe.close() != 0 || !raw)
        return null;
    try {
        let result = json(raw);
        if (type(result) == "object" && result.version === 1)
            return result;
    }
    catch (e) {
        return null;
    }
    return null;
}

// system() defers ucode signal handlers until its child exits. A long
// autotune operation checks for cancellation only between safe steps.
// A one-byte reply makes the handler run before the next step, without
// polling, PID signalling or leaving a shared cancel file behind.
function rust_autotune(args, module) {
    let pair = fs.pipe();
    if (!pair)
        exit(1);
    let stop = false;
    for (let name in [ "SIGINT", "SIGTERM", "SIGHUP" ])
        if (module != "autotune/apply" || signal(name) != "ignore")
            signal(name, function() { stop = true; });
    let parent = fs.readlink("/proc/self");
    if (!match(parent || "", /^[1-9][0-9]*$/))
        exit(1);
    let child = fs.popen("PROKOP_RUST_PARENT=" + parent + ":$$ exec " + shell_command(args) +
        " </proc/self/fd/" + pair[0].fileno(), "r");
    pair[0].close();
    if (!child)
        exit(1);
    signal("PIPE", "ignore");
    for (let line = child.read("line"); line != null && line != ""; line = child.read("line")) {
        if (line === "prokop:cancel?\n") {
            if (pair[1].write(stop ? "1" : "0") != 1)
                break;
            pair[1].flush();
        }
        else
            print(line);
    }
    pair[1].close();
    let code = child.close();
    exit(code == null || code < 0 ? 1 : code);
}

// Choose once before a potentially stateful operation. A failed start,
// commit or rollback must never be replayed through another backend.
function rust_dispatch(module, source, args) {
    let worker = getenv("PROKOP_RUST_CORE") || "/usr/libexec/prokop-core";
    if (substr(worker, 0, 1) != "/" || !fs.access(worker, "x"))
        return;
    let cap = rust_result("router-v1", [ "supports", module ], []);
    if (cap?.kind !== module)
        return;
    let root = fs.realpath(source) || source;
    for (let part in split(module, "/"))
        root = fs.dirname(root);
    // The installed entry point stays visible in /proc for lock owners.
    // Use this interpreter for private UCI reads, even with a custom PATH.
    let interpreter = fs.readlink("/proc/self/exe") || "ucode";
    // Preserve explicit -L overlays (custom bindings, staged upgrades).
    // Child commands still use PROKOP_LIB, which can point elsewhere.
    let extra = [];
    for (let path in REQUIRE_SEARCH_PATH) {
        if (substr(path, -5) != "/*.uc")
            continue;
        let dir = substr(path, 0, length(path) - 5);
        if (dir == root || (fs.realpath(dir) || dir) == root) {
            if (module == "diagnostics/environment" && !fs.stat(root + "/core/clock.uc"))
                continue;
            break;
        }
        if (substr(dir, 0, 1) == "/" && (fs.stat(dir + "/core") || fs.stat(dir + "/config") || fs.stat(dir + "/uci.uc")))
            push(extra, "--library", dir);
    }
    let argv = [ worker, "router-v1", module, ...extra, "--ucode", interpreter, root + "/" + module + ".uc", ...args ];
    if (module == "autotune/isolation" || module == "autotune/apply" ||
        (module == "autotune/manager" && index([ "run", "if-due", "run-job", "apply", "apply-job" ], args[0]) >= 0))
        rust_autotune(argv, module);
    let status = system(argv);
    exit(status == null || status < 0 ? 1 : status);
}

function complete_lines(text, bytes) {
    return type(text) == "string" && length(text) === bytes &&
        (bytes == 0 || substr(text, bytes - 1, 1) == "\n");
}

return {
    complete_lines,
    rust_pipe,
    rust_result,
    rust_dispatch,
    as_string,
    read_json_file,
    read_stdin,
    read_stdin_json,
    write_json,
    write_compact_string_array,
    csv_to_json_array,
    write_json_file,
    write_private_json_file,
    strip_internal_fields,
    array_or_empty,
    object_or_empty,
    object_key_count,
    option,
    list_option,
    bool_value,
    bool_option,
    section_enabled,
    int_option,
    duration_seconds,
    automatic_update_seconds,
    automatic_update_interval,
    output_network_interface,
    clash_api_secret,
    random_hex_secret,
    shell_quote,
    shell_command,
    sing_box_check_args
};
