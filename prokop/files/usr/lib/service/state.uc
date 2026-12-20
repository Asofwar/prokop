#!/usr/bin/env ucode

let fs = require("fs");
require("core.common").rust_dispatch("service/state", sourcepath(), ARGV);
let common = require("core.common");
let uci_core = require("core.uci");
let netstat = require("core.netstat");
let runtime_lock = require("core.runtime_lock");
let durable = require("core.durable");
let process_identity = require("core.process_identity");
let rule_config = require("config.rule");
let rule_conditions = require("routing.rule_conditions");
let connections = require("config.connections");
let zapret_validator = require("providers.zapret.validator");
let zapret2_validator = require("providers.zapret2.validator");
let byedpi_validator = require("providers.byedpi.validator");
let queue_limit = require("providers.nfqueue.queue_limit");
const CONFIG_NAME = getenv("PROKOP_CONFIG_NAME") || "prokop";
const LIB_DIR = getenv("PROKOP_LIB") || "/usr/lib/prokop";
const DEFAULT_PENDING_RELOAD_FILE = getenv("PROKOP_PENDING_RELOAD_FILE") || "/var/run/prokop/reload.pending";
const DEFAULT_SERVICE_INIT = getenv("PROKOP_SERVICE_INIT") || "/etc/init.d/prokop";
const SING_BOX_INIT = getenv("PROKOP_SING_BOX_INIT") || "/etc/init.d/sing-box";
const ZAPRET_DEFAULT_NFQWS_OPT = getenv("ZAPRET_DEFAULT_NFQWS_OPT") || "";
const ZAPRET2_DEFAULT_NFQWS2_OPT = getenv("ZAPRET2_DEFAULT_NFQWS2_OPT") || "";
const BYEDPI_DEFAULT_CMD_OPTS = getenv("BYEDPI_DEFAULT_CMD_OPTS") || "";
const SB_DNS_INBOUND_ADDRESS = require("core.dns_inbound").ADDRESS;
const SB_TPROXY_INBOUND_PORT = getenv("SB_TPROXY_INBOUND_PORT") || "1602";
const SB_TPROXY_INBOUND6_ADDRESS = getenv("SB_TPROXY_INBOUND6_ADDRESS") || "::1";
const DIAGNOSTICS_RUNTIME_UC = LIB_DIR + "/diagnostics/runtime.uc";
// Written by an explicit stop (service/initd.uc before it waits for
// reload.lock, service/lifecycle.uc `prokop stop`) and removed only by an
// explicit start or restart (service/initd.uc, service/lifecycle.uc): no
// reload brings back the runtime it took down (D-15, UC-056). Its second
// line names who asked for the stop (service/initd.uc stop_request_source).
// It lives in runtime state (no flash writes) and ends with a reboot. With
// autostart enabled the start at boot is an explicit start anyway. With
// autostart disabled no start is recorded after a reboot
// (service/initd.uc EXPLICIT_START_FILE), and a runtime that was not started
// since boot is held down like a stopped one: no reload (a manual one, a
// snapshot restore, a list update) starts it (D-15(a)).
const STOP_REQUESTED_FILE = getenv("PROKOP_STOP_REQUESTED_FILE") ||
    (getenv("PROKOP_RUNTIME_STATE_DIR") || "/var/run/prokop") + "/stop.requested";
// Written by a managed package upgrade (components/action.uc,
// write_managed_upgrade_sing_box_marker below): the pre-upgrade sing-box.
const MANAGED_UPGRADE_SING_BOX_MARKER = getenv("PROKOP_MANAGED_UPGRADE_SING_BOX_MARKER") || "/tmp/prokop-managed-upgrade-sing-box";
// Prokop's sing-box executable: the sing-box package and every managed
// binary variant install it here.
const SING_BOX_BIN = getenv("PROKOP_SING_BOX_BIN") || "/usr/bin/sing-box";
// The temporary list sing-box of a cold start (singbox/runtime.uc).
const LIST_BOOTSTRAP_DIR = getenv("PROKOP_LIST_BOOTSTRAP_DIR") ||
    (getenv("PROKOP_RUNTIME_STATE_DIR") || "/var/run/prokop") + "/list-bootstrap";
// How many times more a conflict of extra sing-box processes is looked at
// (sing_box_process_conflict).
const SING_BOX_CONFLICT_RECHECKS = 3;
// Smart Detect's probe sing-box (experiments/smart_detect.uc).
const SMART_DETECT_DIR = getenv("PROKOP_SMART_DETECT_DIR") || "/var/run/prokop/smart-detect";
// The sing-box configuration Prokop generates when settings.config_path is
// not set (killswitch/runtime.uc, routing/resolve.uc).
const DEFAULT_SING_BOX_CONFIG_PATH = "/etc/sing-box/config.json";
const SING_BOX_RUNTIME_CONFIG = getenv("PROKOP_SING_BOX_RUNTIME_CONFIG") || (getenv("PROKOP_RUNTIME_STATE_DIR") || "/var/run/prokop") + "/sing-box-runtime.json";

function as_string(value) {
    return value == null ? "" : "" + value;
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

function write_text_file(path, text) {
    let result = fs.writefile(path, as_string(text));
    if (result == null)
        return false;
    if (type(result) == "boolean" && !result)
        return false;
    return true;
}

function unlink_file(path) {
    try {
        fs.unlink(as_string(path));
    }
    catch (e) {
    }
}

function shell_quote(value) {
    return "'" + replace(as_string(value), /'/g, "'\\''") + "'";
}

function command_from_args(args) {
    let parts = [];

    for (let arg in args)
        push(parts, shell_quote(arg));

    return join(" ", parts);
}

function command_output_from_args(args) {
    let pipe = fs.popen(command_from_args(args), "r");
    if (!pipe)
        return "";

    let data = pipe.read("all");
    let status = pipe.close();
    if (status != 0 || data == null)
        return "";

    return as_string(data);
}

function command_trimmed_output_from_args(args) {
    return replace(command_output_from_args(args), /[\r\n]+$/g, "");
}

function command_success_from_args(args) {
    return system(command_from_args(args) + " >/dev/null 2>&1") == 0;
}

function command_start_without_procd_lock(args) {
    return system(command_from_args(args) + " >/dev/null 2>&1 1000>&- &") == 0;
}

function uci_get(path) {
    return uci_core.get(path);
}

function uci_exists(path) {
    return uci_core.exists(path);
}

function object_or_empty(value) {
    return type(value) == "object" ? value : {};
}

function file_first_line(path) {
    let data = fs.readfile(path);
    if (data == null)
        exit(1);

    let newline = index(data, "\n");
    print(newline >= 0 ? substr(data, 0, newline) : data, "\n");
}

function read_state_value(path, needle) {
    let data = fs.readfile(path);
    if (data == null)
        exit(1);

    needle = as_string(needle);
    for (let line in split(data, "\n")) {
        let equals = index(line, "=");
        let key = equals >= 0 ? substr(line, 0, equals) : line;
        if (key == needle) {
            print(equals >= 0 ? substr(line, equals + 1) : line, "\n");
            return;
        }
    }
}

function state_has_key(path, needle) {
    let data = fs.readfile(path);
    if (data == null)
        return false;

    needle = as_string(needle);
    for (let line in split(data, "\n")) {
        let equals = index(line, "=");
        let key = equals >= 0 ? substr(line, 0, equals) : line;
        if (key == needle)
            return true;
    }

    return false;
}

const RELOAD_STATE_FIELDS = [
    "format",
    "service_trigger_signature",
    "dnsmasq_signature",
    "sing_box_signature",
    "nft_signature",
    "zapret_queue_signature",
    "zapret_runtime_signature",
    "zapret2_queue_signature",
    "zapret2_runtime_signature",
    "byedpi_runtime_signature",
    "list_signature",
    "cron_signature",
    "urltest_enabled_sections",
    "dont_touch_dhcp"
];

function reload_state_text(values) {
    let output = "";
    values = object_or_empty(values);

    for (let field in RELOAD_STATE_FIELDS)
        output += field + "=" + as_string(values[field]) + "\n";

    return output;
}

function parent_dir(path) {
    path = as_string(path);
    let slash = rindex(path, "/");
    if (slash < 0)
        return "";
    return substr(path, 0, slash);
}

function ensure_parent_dir(path) {
    let dir = parent_dir(path);
    if (dir == "" || dir == ".")
        return true;
    return command_success_from_args([ "mkdir", "-p", dir ]);
}

function numeric_text(value) {
    return match(as_string(value), /^[0-9]+$/) != null;
}

function current_epoch() {
    let value = command_trimmed_output_from_args([ "date", "+%s" ]);
    return numeric_text(value) ? value : "0";
}

function current_year() {
    let value = command_trimmed_output_from_args([ "date", "+%Y" ]);
    return numeric_text(value) ? int(value) : null;
}

function time_sync_needed(year) {
    if (year == null)
        return false;
    return int(year) < 2024;
}

// One query, bounded: it runs under reload.lock, and `ntpd -q` without an
// answer (WAN down, NTP blocked) never returns (A5).
const NTPD_QUERY_TIMEOUT_SECONDS = getenv("PROKOP_NTPD_QUERY_TIMEOUT_SECONDS") || "15";

function sync_time_if_needed() {
    if (!time_sync_needed(current_year()))
        return;

    let ntpd = command_from_args([
        getenv("PROKOP_NTPD") || "/usr/sbin/ntpd",
        "-q",
        "-p", "194.190.168.1",
        "-p", "216.239.35.0",
        "-p", "216.239.35.4",
        "-p", "162.159.200.1",
        "-p", "162.159.200.123"
    ]);
    let timeout = numeric_text(NTPD_QUERY_TIMEOUT_SECONDS) ? NTPD_QUERY_TIMEOUT_SECONDS : "15";
    let script = ntpd + " >/dev/null 2>&1 & child=$!; " +
        "(sleep " + timeout + "; kill -KILL \"$child\" 2>/dev/null) >/dev/null 2>&1 & watchdog=$!; " +
        "wait \"$child\"; rc=$?; kill \"$watchdog\" 2>/dev/null; exit \"$rc\"";
    command_success_from_args([ "sh", "-c", script ]);
}

// Unique per write, as in service/initd.uc: a caller comparing markers sees a
// second request even within the same second.
function mark_pending_reload(path, reason) {
    path = as_string(path || DEFAULT_PENDING_RELOAD_FILE);
    reason = as_string(reason || "pending");

    if (!ensure_parent_dir(path))
        exit(1);

    let now = clock();
    let request = sprintf("%s.%d.%09d", as_string(fs.readlink("/proc/self") || "0"), now[0], now[1]);
    if (!write_text_file(path, "reason=" + reason + "\nupdated_at=" + current_epoch() + "\nrequest=" + request + "\n"))
        exit(1);
}

function consume_pending_reload(path) {
    path = as_string(path || DEFAULT_PENDING_RELOAD_FILE);
    if (fs.stat(path) == null)
        return false;

    unlink_file(path);
    return true;
}

function run_pending_reload_if_requested(path, init_script) {
    path = as_string(path || DEFAULT_PENDING_RELOAD_FILE);
    init_script = as_string(init_script || DEFAULT_SERVICE_INIT);

    if (!consume_pending_reload(path))
        return true;

    command_success_from_args([ "logger", "-t", "prokop", "[info] Applying pending Prokop reload" ]);
    // Do not acknowledge the durable request before its replacement owns the
    // reload handoff. A detached init.d invocation leaves a window in which a
    // latency worker can take reload.lock again while the marker is gone.
    // The nested init.d is waited for, so it keeps the procd service lock of
    // this process (fd 1000): rc.common then takes it from the inherited
    // descriptor. Closing fd 1000, as detached workers must, makes the child
    // open the lock anew and wait for its own waiting ancestor.
    if (system(shell_quote(init_script) + " reload pending </dev/null >/dev/null 2>&1") != 0) {
        mark_pending_reload(path, "pending_handoff_failed");
        command_success_from_args([ "logger", "-t", "prokop", "[warn] Pending Prokop reload handoff failed; request was retained" ]);
        return false;
    }

    return true;
}

// Runtime directory locks. Global order: a process that holds more than one
// takes them in this order and never waits for an earlier one while it holds
// a later one (UC-054):
//   1. automatic-latency-test.lock: only ever try-acquired; the automatic
//      latency test (diagnostics/runtime.uc) holds it while it waits for
//      reload.lock.
//   2. reload.lock: start, reload and stop (service/initd.uc, around `prokop
//      start`, `prokop reload` and `prokop stop`; stop waits for it only for
//      a bounded time), the list worker and the subscription update
//      (components/updates.uc), dns_failover_apply (service/lifecycle.uc),
//      the automatic latency test.
//   3. subscription-update.lock: start_main (service/lifecycle.uc), inside
//      reload.lock for a start and for a reload that restarts the runtime,
//      after it stopped the deferred bootstrap retry (UC-057; the start's
//      own deferred bootstrap still downloads under both locks, a known
//      remainder); the subscription update, after reload.lock; the deferred
//      subscription bootstrap retry (subscription/cache.uc), which holds
//      nothing else and releases it before it requests a reload. A forced
//      subscription update does not wait for the retry's download inside
//      reload.lock (UC-057): it releases reload.lock, waits holding nothing
//      else (taking the lock and letting go of it at once), and takes both
//      again in order.
//   4. killswitch.lock (killswitch/runtime.uc): taken last and never held
//      while waiting for another lock; start and reload refresh the
//      kill-switch inside their reload.lock, a manual sync or removal takes
//      reload.lock first (UC-210).
// The lock protocol and the owner record: core/runtime_lock.uc.
function release_runtime_dir_lock(lock_dir, owner_pid) {
    return runtime_lock.release(lock_dir, owner_pid);
}

function acquire_runtime_dir_lock(lock_dir, owner_pid) {
    return runtime_lock.acquire(lock_dir, owner_pid);
}

function acquire_runtime_dir_lock_wait(lock_dir, owner_pid, timeout) {
    let timeout_text = as_string(timeout == null ? "300" : timeout);
    timeout = numeric_text(timeout_text) ? int(timeout_text, 10) : 300;
    // The monotonic clock: NTP stepping the wall clock at boot cut this
    // wait short (LC-6).
    let start = clock(true)[0];

    while (!acquire_runtime_dir_lock(lock_dir, owner_pid)) {
        if (clock(true)[0] - start >= timeout)
            return false;
        command_success_from_args([ "sleep", "2" ]);
    }

    return true;
}

function write_reload_state(path, values) {
    if (!ensure_parent_dir(path))
        exit(1);

    if (!fs.writefile(path, reload_state_text(values)))
        exit(1);
}

// A start or reload whose cron refresh failed records the cron settings as
// unapplied: no settings have this signature, so the next reload sees them
// changed and refreshes the scheduled jobs again (service/lifecycle.uc
// keep_cron_refresh_pending).
const CRON_SIGNATURE_UNAPPLIED = "unapplied";

function mark_reload_state_cron_unapplied(path) {
    let data = fs.readfile(path);
    if (data == null)
        return false;

    let output = "";
    for (let line in split(data, "\n"))
        if (line != "" && substr(line, 0, 15) != "cron_signature=")
            output += line + "\n";
    output += "cron_signature=" + CRON_SIGNATURE_UNAPPLIED + "\n";
    return durable.checked_replace(durable.temp_path(path), path, output, null);
}

function copy_file(source, target) {
    let data = fs.readfile(source);
    if (data == null)
        return false;
    if (!ensure_parent_dir(target))
        return false;
    return write_text_file(target, data);
}

function cleanup_rule_condition_cache(path) {
    path = as_string(path);
    if (path != "")
        command_success_from_args([ "rm", "-rf", path ]);
    system("rm -rf /tmp/prokop-rule-cache.* >/dev/null 2>&1");
}

function cleanup_reload_state_snapshots(path) {
    path = as_string(path);
    if (path == "")
        return;

    for (let snapshot_path in fs.glob(path + ".snapshot.*"))
        unlink_file(snapshot_path);
}

function clear_reload_state(path, snapshot_path) {
    unlink_file(path);
    if (as_string(snapshot_path) != "")
        unlink_file(snapshot_path);
    cleanup_reload_state_snapshots(path);
}

function remove_file(path) {
    unlink_file(path);
}

function reload_state_values_from_args(offset) {
    let values = {};
    offset = int(offset || 0);

    for (let i = 0; i < length(RELOAD_STATE_FIELDS); i++)
        values[RELOAD_STATE_FIELDS[i]] = ARGV[i + offset];

    return values;
}

function response_success() {
    let value = read_stdin_json();
    return type(value) == "object" && value.success === true;
}

function stdin_first_field() {
    let data = read_stdin();
    let newline = index(data, "\n");
    let line = newline >= 0 ? substr(data, 0, newline) : data;
    let fields = split(trim(as_string(line)), /[ \t\r\n]+/);

    if (length(fields) > 0 && fields[0] != "")
        print(fields[0], "\n");
}

// sing-box run as its own user (singbox/unprivileged.uc): procd may hand
// the capabilities over through ujail, which then stays sing-box's parent
// and is what procd reports as the instance's PID. Such an instance is the
// ujail whose command line runs `-- <...>/sing-box run ...`, and sing-box
// is its one sing-box child: every check of the runtime (provenance,
// ownership, signals) is made on that child, as on the sing-box procd
// starts directly. A ujail without exactly one such child stays the PID
// procd reported, which is no sing-box: fail closed.
// (Self-contained: it is used above the helpers further down.)
function jailed_sing_box_child(pid) {
    let name = (path) => {
        path = as_string(path);
        return substr(path, rindex(path, "/") + 1);
    };
    pid = int(pid || 0);
    if (pid <= 0 || name(fs.readlink("/proc/" + pid + "/exe")) != "ujail")
        return pid;
    let argv = split(as_string(fs.readfile("/proc/" + pid + "/cmdline")), "\0");
    let separator = index(argv, "--");
    if (separator < 0 || separator + 2 >= length(argv) ||
        name(argv[separator + 1]) != "sing-box" || argv[separator + 2] != "run")
        return pid;
    let child = 0;
    for (let stat_path in fs.glob("/proc/[0-9]*/stat")) {
        let candidate = split(as_string(stat_path), "/")[2];
        let exe = name(fs.readlink("/proc/" + candidate + "/exe"));
        if ((exe != "sing-box" && exe != "sing-box (deleted)") || process_identity.parent_pid(candidate) != "" + pid)
            continue;
        if (child > 0)
            return pid;
        child = int(candidate);
    }
    return child > 0 ? child : pid;
}

function sing_box_service_pid_from_value(value) {
    let service = type(value) == "object" ? value["sing-box"] : null;
    let instances = service && type(service.instances) == "object" ? service.instances : {};

    for (let _, instance in instances) {
        if (type(instance) == "object" && instance.running === true && int(instance.pid || 0) > 0)
            return int(instance.pid);
    }

    return 0;
}

function sing_box_service_pid() {
    let pid = jailed_sing_box_child(sing_box_service_pid_from_value(read_stdin_json()));
    if (pid > 0)
        print(pid, "\n");
}

// The UI state snapshot (ui-runtime-state) asks procd once and reuses the
// answer; every other mode observes procd afresh on each call, as the
// transitions and their double observations need.
let service_list_memo = null;
let mode_memoizes_service_list = false;

function sing_box_service_pid_runtime() {
    let data = service_list_memo;
    if (data == null) {
        data = command_output_from_args([ "ubus", "call", "service", "list", "{\"name\":\"sing-box\"}" ]);
        if (mode_memoizes_service_list)
            service_list_memo = data;
    }
    try {
        return jailed_sing_box_child(sing_box_service_pid_from_value(json(data)));
    }
    catch (e) {
        return 0;
    }
}

function path_basename(path) {
    path = as_string(path);
    let slash = rindex(path, "/");
    return slash >= 0 ? substr(path, slash + 1) : path;
}

// A sing-box whose package was replaced under a running process keeps serving
// traffic, but the kernel renames its executable link to "sing-box (deleted)".
// Such a process is still ours and must stay recognizable, otherwise every
// ownership check treats the runtime as vanished and the transition stalls.
function sing_box_exe_path(path) {
    let basename = path_basename(path);
    return basename == "sing-box" || basename == "sing-box (deleted)";
}

function sing_box_exe_kind(path) {
    let basename = path_basename(path);
    if (basename == "sing-box")
        return "current";
    return basename == "sing-box (deleted)" ? "deleted" : "other";
}

// The executable link of a process, read in-process: the UI state poll scans
// every /proc entry, and a forked readlink per entry made its cost grow with
// the process count (UC-146). '' for a kernel thread or a gone process.
function pid_exe_link(pid) {
    return as_string(fs.readlink("/proc/" + as_string(pid) + "/exe"));
}

function pid_is_sing_box(pid) {
    pid = as_string(pid);
    if (match(pid, /^[0-9]+$/) == null)
        return false;

    return sing_box_exe_path(pid_exe_link(pid));
}

function pid_has_current_sing_box_exe(pid) {
    return sing_box_exe_kind(pid_exe_link(pid)) == "current";
}

function pid_has_deleted_sing_box_exe(pid) {
    return sing_box_exe_kind(pid_exe_link(pid)) == "deleted";
}

function process_start_ticks(stat) {
    let fields = process_identity.stat_fields(stat);
    if (fields == null || length(fields) < 20)
        return null;

    let start_ticks = fields[19];
    if (match(start_ticks, /^[0-9]+$/) == null)
        return null;

    return int(start_ticks);
}

function process_start_ticks_for_pid(pid) {
    pid = as_string(pid);
    if (match(pid, /^[0-9]+$/) == null)
        return null;
    return process_start_ticks(fs.readfile("/proc/" + pid + "/stat"));
}

function process_age_seconds_from_ticks(start_ticks, current_ticks) {
    start_ticks = as_string(start_ticks);
    current_ticks = as_string(current_ticks);
    if (match(start_ticks, /^[0-9]+$/) == null || match(current_ticks, /^[0-9]+$/) == null)
        return null;

    start_ticks = int(start_ticks);
    current_ticks = int(current_ticks);
    if (current_ticks < start_ticks)
        return null;

    return int((current_ticks - start_ticks) / 100);
}

function process_age_seconds(pid) {
    pid = as_string(pid);
    if (match(pid, /^[0-9]+$/) == null)
        return null;

    let start_ticks = process_start_ticks(fs.readfile("/proc/" + pid + "/stat"));
    if (start_ticks == null)
        return null;

    let current_ticks = process_start_ticks(command_output_from_args([ "cat", "/proc/self/stat" ]));
    return process_age_seconds_from_ticks(start_ticks, current_ticks);
}

function sing_box_pid_replaced(previous_pid, current_pid, current_is_sing_box) {
    previous_pid = int(previous_pid || 0);
    current_pid = int(current_pid || 0);
    current_is_sing_box = lc(as_string(current_is_sing_box));
    let executable_matches = current_is_sing_box == "1" || current_is_sing_box == "true" ||
        current_is_sing_box == "yes" || current_is_sing_box == "on";
    return current_pid > 0 && executable_matches &&
        (previous_pid <= 0 || current_pid != previous_pid);
}

function sing_box_reload_previous_pid(previous_pid, config_hash_before, config_hash_after) {
    previous_pid = as_string(previous_pid);
    if (as_string(config_hash_before) == as_string(config_hash_after) ||
        match(previous_pid, /^[0-9]+$/) == null || int(previous_pid) <= 0)
        return 0;
    return int(previous_pid);
}

function arg_bool(value) {
    value = lc(as_string(value));
    return value == "1" || value == "true" || value == "yes" || value == "on";
}

function sing_box_runtime_reload_needed(config_hash_before, config_hash_after, force) {
    return arg_bool(force) || as_string(config_hash_before) != as_string(config_hash_after);
}

function sing_box_service_running() {
    let pid = sing_box_service_pid_runtime();
    return pid > 0 && pid_is_sing_box(pid);
}

// sing-box commands that do their work and exit without opening a
// listener: Prokop runs them for a moment (check and rule-set in list and
// subscription updates, version in the requirements check), and so may
// anything else. None of them is a runtime, whoever started it (F4).
const SING_BOX_ONE_SHOT_COMMANDS = {
    check: true, version: true, format: true, "rule-set": true,
    merge: true, generate: true, help: true, completion: true
};
// sing-box's global options that take a value (the next word, unless it is
// given as --option=value).
const SING_BOX_VALUE_OPTIONS = {
    "-c": true, "--config": true, "-C": true, "--config-directory": true,
    "-D": true, "--directory": true
};

function sing_box_one_shot_argv(argv) {
    for (let i = 1; i < length(argv); i++) {
        let word = as_string(argv[i]);
        if (SING_BOX_VALUE_OPTIONS[word]) {
            i++;
            continue;
        }
        if (substr(word, 0, 1) == "-")
            continue;
        return SING_BOX_ONE_SHOT_COMMANDS[word] === true;
    }
    return false;
}

function process_argv(pid) {
    let raw = fs.readfile("/proc/" + as_string(pid) + "/cmdline");
    if (raw == null)
        return null;
    let argv = split(raw, "\0");
    if (length(argv) > 0 && argv[length(argv) - 1] == "")
        pop(argv);
    return argv;
}

function sing_box_one_shot_process(pid) {
    let ticks = process_identity.start_ticks(pid);
    if (ticks == "")
        return false;
    let argv = process_argv(pid);
    // The command line must belong to the process whose start was seen.
    return argv != null && process_identity.start_ticks(pid) == ticks && sing_box_one_shot_argv(argv);
}

// Smart Detect's probe (`sing-box run -c <dir>/probe.json`, a few seconds
// on 127.0.0.1:4590-4591) is Prokop's while its record names the very
// process with that exact command line and start ticks, as the temporary
// list sing-box below. The same command line without the record proves
// nothing.
function smart_detect_probe_pid() {
    let saved = process_identity.read_record(SMART_DETECT_DIR + "/probe.pid");
    if (saved == null || saved.ticks == "")
        return "";
    return process_identity.matches_record(saved, "sing-box",
        [ "sing-box", "run", "-c", SMART_DETECT_DIR + "/probe.json" ], true, true);
}

// A sing-box that is no competitor of a runtime: a one-shot command, or
// Smart Detect's recorded probe (probe_pid, read once per scan).
function sing_box_transient_helper(pid, probe_pid) {
    return (probe_pid != "" && as_string(pid) == probe_pid) || sing_box_one_shot_process(pid);
}

// skip_pid: a process not to count (the temporary list sing-box below).
// Transient helpers (sing_box_transient_helper) are never counted.
function sing_box_process_count(skip_pid) {
    let count = 0;
    let probe_pid = null;
    for (let exe_path in fs.glob("/proc/[0-9]*/exe")) {
        let parts = split(as_string(exe_path), "/");
        if (length(parts) < 4 || parts[2] == skip_pid || !pid_is_sing_box(parts[2]))
            continue;
        if (probe_pid == null)
            probe_pid = smart_detect_probe_pid();
        if (!sing_box_transient_helper(parts[2], probe_pid))
            count++;
    }
    return count;
}

// A9: the temporary sing-box a cold start runs for its list download
// (singbox/runtime.uc list_bootstrap_run), recorded with its PID and start
// ticks in Prokop's runtime state. It is Prokop's while that record still
// names the very process, with its own command line (LC-7): a start that
// was killed meanwhile leaves it running, and the next start, a stop and a
// restart stop it by that record instead of refusing an ambiguous runtime.
function list_bootstrap_process() {
    let saved = process_identity.read_record(LIST_BOOTSTRAP_DIR + "/sing-box.pid");
    if (saved == null || saved.ticks == "")
        return null;
    let argv = [ "sing-box", "run", "-c", LIST_BOOTSTRAP_DIR + "/config.json", "-D", LIST_BOOTSTRAP_DIR ];
    if (process_identity.matches_record(saved, "sing-box", argv, true, true) == "")
        return null;
    return { pid: saved.pid, ticks: saved.ticks, argv };
}

function verified_sing_box_runtime(first_pid, first_ticks, first_identity, process_count,
                                    final_pid, final_ticks, final_identity) {
    if (int(first_pid) <= 0 || first_ticks == null || final_ticks == null ||
        !first_identity || !final_identity || int(process_count) != 1 ||
        int(first_pid) != int(final_pid) || int(first_ticks) != int(final_ticks))
        return null;
    return { pid: int(first_pid), start_ticks: int(first_ticks) };
}

function sing_box_runtime_provenance() {
    let pid = sing_box_service_pid_runtime();
    let start_ticks = process_start_ticks_for_pid(pid);
    if (pid <= 0 || start_ticks == null || !pid_is_sing_box(pid))
        return null;

    // The second observation must still name the very process whose start
    // time and executable were checked before scanning for competitors.
    return verified_sing_box_runtime(pid, start_ticks, true, sing_box_process_count(),
        sing_box_service_pid_runtime(), process_start_ticks_for_pid(pid), pid_is_sing_box(pid));
}

// A service PID on its own only proves that procd has one expected child. It
// does not exclude an older or orphaned sing-box process which could still
// own sockets or serve traffic. Require that the procd-owned process is the
// sole sing-box executable before accepting the runtime as healthy. Do not
// kill by executable name here: ownership of a non-procd process is unknown.
function sing_box_single_owned_service_runtime() {
    return sing_box_runtime_provenance() != null;
}

function sing_box_current_owned_service_runtime() {
    let provenance = sing_box_runtime_provenance();
    return provenance != null && pid_has_current_sing_box_exe(provenance.pid) &&
        process_start_ticks_for_pid(provenance.pid) == provenance.start_ticks;
}

function sing_box_deleted_owned_service_runtime() {
    let provenance = sing_box_runtime_provenance();
    return provenance != null && pid_has_deleted_sing_box_exe(provenance.pid) &&
        process_start_ticks_for_pid(provenance.pid) == provenance.start_ticks;
}

// The temporary list sing-box is no competitor of procd's instance; next to
// that instance it still is one (sing_box_runtime_provenance counts it).
// "extra" when the only doubt is sing-box processes besides procd's
// instance (or besides none): procd's PID, when it reports one, names a
// sing-box whose start ticks held. "other" for any other doubt (procd
// reports a PID that is no sing-box or that it is replacing).
function sing_box_process_conflict_observation() {
    let bootstrap = list_bootstrap_process();
    if (sing_box_process_count(bootstrap?.pid) == 0 || sing_box_single_owned_service_runtime())
        return "";
    let pid = sing_box_service_pid_runtime();
    if (pid <= 0)
        return "extra";
    let ticks = process_start_ticks_for_pid(pid);
    if (ticks == null || !pid_is_sing_box(pid) || sing_box_service_pid_runtime() != pid ||
        process_start_ticks_for_pid(pid) != ticks)
        return "other";
    return "extra";
}

// rechecks: how many more times (1 s apart; BusyBox sleep takes whole
// seconds) an "extra" doubt is looked at before it is reported. A sing-box
// that only ran for a moment (a helper, a probe caught before its record was
// written) is gone by then; one that stays fails closed as before. Every
// look is the full proof: nothing is killed and nothing is assumed.
function sing_box_process_conflict(rechecks) {
    rechecks = int(rechecks || 0);
    let observation = sing_box_process_conflict_observation();
    while (observation == "extra" && rechecks > 0) {
        command_success_from_args([ "sleep", "1" ]);
        rechecks--;
        observation = sing_box_process_conflict_observation();
    }
    return observation != "";
}

function stopped_owned_pid_observation(expected_ticks, current_ticks, owned_identity, process_count, service_pid) {
    if (current_ticks != null) {
        if (int(current_ticks) != int(expected_ticks))
            return "reused";
        if (int(process_count) > (owned_identity ? 1 : 0))
            return "extra";
        return "wait";
    }
    if (int(process_count) > 0)
        return "extra";
    return int(service_pid) <= 0 ? "exited" : "wait";
}

function log_controlled_transition_failure(reason, provenance) {
    let expected_pid = provenance == null ? 0 : provenance.pid;
    let expected_ticks = provenance == null ? 0 : provenance.start_ticks;
    let observed_pid = sing_box_service_pid_runtime();
    let process_count = sing_box_process_count();
    command_success_from_args([
        "logger", "-t", "prokop", "[fatal] Controlled sing-box transition refused: " + as_string(reason) +
        " (expected_pid=" + as_string(expected_pid) +
        ", expected_start_ticks=" + as_string(expected_ticks) +
        ", observed_procd_pid=" + as_string(observed_pid) +
        ", sing_box_process_count=" + as_string(process_count) + ")"
    ]);
}

// procd can keep reporting an exited child for a short while after /proc no
// longer holds any sing-box executable. That is safe to wait out, but it is not
// authority to signal the reported PID: it may already have been reused. Fail
// closed if a real sing-box appears before the service state converges.
function wait_for_stale_sing_box_service_pid(timeout, transition) {
    timeout = int(timeout || 15);

    while (timeout >= 0) {
        let process_count = sing_box_process_count();
        let service_pid = sing_box_service_pid_runtime();

        if (process_count > 0) {
            log_controlled_transition_failure(
                "real sing-box appeared while waiting for stale procd PID before " + as_string(transition),
                null
            );
            return false;
        }
        if (service_pid <= 0) {
            // The process scan and the ubus query are separate snapshots, so a
            // process can appear between them. Confirm the converged pair once
            // more before declaring the transition safe.
            process_count = sing_box_process_count();
            service_pid = sing_box_service_pid_runtime();
            if (process_count > 0) {
                log_controlled_transition_failure(
                    "real sing-box appeared while confirming stale procd PID cleanup before " + as_string(transition),
                    null
                );
                return false;
            }
            if (service_pid <= 0)
                return true;
        }

        if (timeout <= 0)
            break;
        command_success_from_args([ "sleep", "1" ]);
        timeout--;
    }

    log_controlled_transition_failure(
        "timed out waiting for stale procd PID to clear before " + as_string(transition),
        null
    );
    return false;
}

// Stop only a sole, procd-owned Prokop runtime and wait for that exact
// PID/starttime to disappear. A foreign or unexpected process is never
// stopped, and no replacement is allowed while any sing-box remains.
function stop_managed_sing_box_and_wait(timeout) {
    timeout = int(timeout || 15);
    let process_count = sing_box_process_count();
    let service_pid = sing_box_service_pid_runtime();

    if (process_count == 0 && service_pid <= 0)
        return true;

    // No executable left, but procd still reports one: wait for that stale
    // state instead of refusing the transition outright.
    if (process_count == 0 && service_pid > 0)
        return wait_for_stale_sing_box_service_pid(timeout, "stop");

    let provenance = sing_box_runtime_provenance();
    if (provenance == null) {
        log_controlled_transition_failure("ownership is ambiguous before stop", null);
        return false;
    }

    if (!command_success_from_args([ SING_BOX_INIT, "stop" ])) {
        log_controlled_transition_failure("sing-box stop command failed", provenance);
        return false;
    }

    while (timeout >= 0) {
        let current_ticks = process_start_ticks_for_pid(provenance.pid);
        // Keep tracking this exact child through an executable identity loss.
        // A recognized process elsewhere remains ambiguous, including while
        // the original child is exiting. Never accept PID reuse or a stale
        // procd PID as proof that the stop has completed.
        let observation = stopped_owned_pid_observation(
            provenance.start_ticks, current_ticks,
            current_ticks != null && pid_is_sing_box(provenance.pid),
            sing_box_process_count(), sing_box_service_pid_runtime()
        );
        if (observation == "reused" || observation == "extra") {
            log_controlled_transition_failure(observation == "reused" ?
                "old PID was reused" : "extra sing-box appeared while stopping", provenance);
            return false;
        }
        if (observation == "exited")
            return true;

        if (timeout <= 0)
            break;
        command_success_from_args([ "sleep", "1" ]);
        timeout--;
    }

    log_controlled_transition_failure("timed out waiting for old managed runtime to exit", provenance);
    return false;
}

function start_managed_sing_box_and_verify(timeout) {
    timeout = int(timeout || 15);
    let process_count = sing_box_process_count();
    let service_pid = sing_box_service_pid_runtime();

    if (process_count == 0 && service_pid > 0) {
        if (!wait_for_stale_sing_box_service_pid(timeout, "start"))
            return false;
    }
    else if (process_count != 0) {
        log_controlled_transition_failure("unexpected sing-box exists before start", null);
        return false;
    }

    // With subscription_hot_update on, sing-box runs a configuration
    // derived from config.json: derived from the config.json this start
    // runs, also after a rollback restored it (singbox/providers.uc).
    if (!command_success_from_args([ "ucode", "-L", LIB_DIR, LIB_DIR + "/singbox/providers.uc", "prepare-runtime" ])) {
        log_controlled_transition_failure("the sing-box runtime configuration could not be derived", null);
        return false;
    }

    // A Prokop start invoked by procd can inherit fd 1000. Detach the nested
    // sing-box service command from that lock, then verify its actual state.
    if (!command_start_without_procd_lock([ SING_BOX_INIT, "start" ])) {
        log_controlled_transition_failure("sing-box start command failed", null);
        return false;
    }

    while (timeout >= 0) {
        if (sing_box_single_owned_service_runtime())
            return true;
        if (sing_box_process_count() > 1) {
            log_controlled_transition_failure("multiple sing-box processes appeared after start", null);
            return false;
        }
        if (timeout <= 0)
            break;
        command_success_from_args([ "sleep", "1" ]);
        timeout--;
    }

    log_controlled_transition_failure("new managed runtime did not become sole procd-owned process", null);
    return false;
}

function controlled_replace_managed_sing_box_runtime(timeout) {
    if (!stop_managed_sing_box_and_wait(timeout))
        return false;
    return start_managed_sing_box_and_verify(timeout);
}

function reload_sing_box_runtime(previous_pid, config_hash_before, config_hash_after, force) {
    if (!sing_box_runtime_reload_needed(config_hash_before, config_hash_after, force)) {
        command_success_from_args([ "logger", "-t", "prokop", "[info] sing-box reload skipped: configuration is unchanged" ]);
        return;
    }

    command_success_from_args([ "logger", "-t", "prokop", "[info] Reloading sing-box runtime" ]);
    let timeout = getenv("PROKOP_SING_BOX_RELOAD_PID_TIMEOUT") || "15";
    if (!controlled_replace_managed_sing_box_runtime(timeout)) {
        command_success_from_args([ "logger", "-t", "prokop", "[fatal] Controlled sing-box replacement failed. Aborted." ]);
        exit(1);
    }
}

// This marker is created only by a current Prokop-managed package transaction.
// It names one already procd-owned process by PID *and* kernel start time, so
// it cannot authorize a PID that was reused after the transaction began.
function write_managed_upgrade_sing_box_marker(path) {
    let provenance = sing_box_runtime_provenance();
    if (provenance == null)
        return false;

    let stamp = clock();
    let temporary = as_string(path) + ".new." + as_string(stamp[0]) + "." + as_string(stamp[1]);
    let body = "format=1\npid=" + as_string(provenance.pid) + "\nstart_ticks=" + as_string(provenance.start_ticks) +
        "\ncreated_at=" + as_string(stamp[0]) + "\n";
    if (fs.writefile(temporary, body) == null) {
        unlink_file(temporary);
        return false;
    }
    if (!fs.rename(temporary, as_string(path))) {
        unlink_file(temporary);
        return false;
    }
    return true;
}

function managed_upgrade_marker_values(path) {
    let values = {};
    let data = fs.readfile(as_string(path));
    if (data == null)
        return null;
    for (let line in split(as_string(data), "\n")) {
        let marker = index(line, "=");
        if (marker <= 0)
            continue;
        values[substr(line, 0, marker)] = substr(line, marker + 1);
    }
    if (values.format != "1" || match(as_string(values.pid), /^[0-9]+$/) == null ||
        match(as_string(values.start_ticks), /^[0-9]+$/) == null ||
        match(as_string(values.created_at), /^[0-9]+$/) == null)
        return null;
    return values;
}

// Wait only for the exact pre-transaction managed process. Every invalid,
// stale, reused or timed-out marker is consumed and fails closed; lifecycle
// subsequently applies its normal all-process ownership guard.
function wait_managed_upgrade_sing_box_exit(path, timeout, max_age) {
    path = as_string(path);
    timeout = int(timeout || 0);
    max_age = int(max_age || 120);
    let marker = managed_upgrade_marker_values(path);
    let now = int(clock()[0]);
    if (marker == null || now < int(marker.created_at) || now - int(marker.created_at) > max_age) {
        unlink_file(path);
        return false;
    }

    while (true) {
        let current_ticks = process_start_ticks_for_pid(marker.pid);
        if (current_ticks == null) {
            unlink_file(path);
            return true;
        }
        if (!pid_is_sing_box(marker.pid) || int(current_ticks) != int(marker.start_ticks)) {
            unlink_file(path);
            return false;
        }
        if (timeout <= 0) {
            unlink_file(path);
            return false;
        }
        command_success_from_args([ "sleep", "1" ]);
        timeout--;
    }
}

// A valid marker of an upgrade that is still in progress: the age that
// service/lifecycle.uc start_inner honours. A failed or refused in-app
// upgrade can leave the marker behind; a stale one names no transition.
function managed_upgrade_marker_fresh(path, max_age) {
    max_age = int(max_age || 120);
    let marker = managed_upgrade_marker_values(path);
    let now = int(clock()[0]);
    return marker != null && now >= int(marker.created_at) && now - int(marker.created_at) <= max_age;
}

function prokop_sing_box_config_path() {
    let path = as_string(uci_get(CONFIG_NAME + ".settings.config_path"));
    return path != "" ? path : DEFAULT_SING_BOX_CONFIG_PATH;
}

// Prokop's executable, also replaced under the running process, seen from
// Prokop's mount namespace. A container's sing-box commonly keeps its own
// configuration at Prokop's path, and its executable may be at Prokop's path
// too, in the container's own filesystem.
function runs_prokop_sing_box(pid, exe) {
    if (exe != SING_BOX_BIN && exe != SING_BOX_BIN + " (deleted)")
        return false;
    let mount_ns = fs.readlink("/proc/" + as_string(pid) + "/ns/mnt");
    return mount_ns != null && mount_ns == fs.readlink("/proc/self/ns/mnt");
}

// A sing-box is Prokop's only by proof (UC-213): procd's 'sing-box'
// instance (Prokop configures and starts that service), the very process
// that a managed upgrade recorded (PID and start ticks), or Prokop's
// sing-box executable that runs Prokop's own configuration file, also
// outside procd, or the temporary list sing-box that its record names
// (list_bootstrap_process). An executable
// named sing-box proves nothing: another program (HomeProxy, a container,
// the user) may run one of its own. Each record keeps the PID, start ticks
// and command line seen here, so that every signal re-checks all of them.
function owned_sing_box_processes(config_path) {
    let owned = {};
    let service_pid = as_string(sing_box_service_pid_runtime());
    let marker = managed_upgrade_marker_values(MANAGED_UPGRADE_SING_BOX_MARKER);
    for (let exe_path in fs.glob("/proc/[0-9]*/exe")) {
        let pid = split(as_string(exe_path), "/")[2];
        let ticks = process_identity.start_ticks(pid);
        if (ticks == "" || !sing_box_exe_path(fs.readlink(exe_path)))
            continue;
        let argv = process_argv(pid);
        // The command line must belong to the process whose start was seen.
        if (argv == null || process_identity.start_ticks(pid) != ticks)
            continue;
        if (pid == service_pid ||
            (marker != null && marker.pid == pid && marker.start_ticks == ticks) ||
            (length(argv) >= 4 && path_basename(argv[0]) == "sing-box" && argv[1] == "run" &&
                argv[2] == "-c" && (argv[3] == config_path || argv[3] == SING_BOX_RUNTIME_CONFIG) &&
                runs_prokop_sing_box(pid, fs.readlink(exe_path))))
            owned[pid] = { pid, ticks, argv };
    }
    let bootstrap = list_bootstrap_process();
    if (bootstrap != null)
        owned[bootstrap.pid] = bootstrap;
    return owned;
}

// Whether procd has a 'sing-box' service: true, false, or null when procd
// cannot be asked.
function sing_box_service_registered() {
    try {
        let services = json(command_output_from_args([ "ubus", "call", "service", "list", "{\"name\":\"sing-box\"}" ]));
        return type(services) == "object" ? services["sing-box"] != null : null;
    }
    catch (e) {
        return null;
    }
}

// A sing-box that Prokop does not own runs (UC-213). Prokop's explicit stop
// leaves it running, and the start after that stop refuses the ambiguous
// runtime.
function foreign_sing_box_present() {
    let owned = owned_sing_box_processes(prokop_sing_box_config_path());
    let probe_pid = smart_detect_probe_pid();
    for (let exe_path in fs.glob("/proc/[0-9]*/exe")) {
        let pid = split(as_string(exe_path), "/")[2];
        if (owned[pid] == null && sing_box_exe_path(fs.readlink(exe_path)) &&
            !sing_box_transient_helper(pid, probe_pid))
            return true;
    }
    return false;
}

// procd respawns its instance until its 'sing-box' service is deleted. Every
// stop of that service deletes it already, so one that is not registered is
// a stopped service, not a failure (UC-194).
function drop_sing_box_service() {
    if (sing_box_service_registered() === false)
        return true;
    if (command_success_from_args([ "ubus", "call", "service", "delete", "{\"name\":\"sing-box\"}" ]))
        return true;
    // procd answers NOT_FOUND for a service that went away meanwhile.
    return sing_box_service_registered() === false;
}

function log_unowned_sing_box_processes(owned) {
    for (let exe_path in fs.glob("/proc/[0-9]*/exe")) {
        let pid = split(as_string(exe_path), "/")[2];
        let exe = fs.readlink(exe_path);
        if (owned[pid] != null || !sing_box_exe_path(exe))
            continue;
        let command = join(" ", process_argv(pid) || []);
        if (length(command) > 256)
            command = substr(command, 0, 256) + "...";
        command_success_from_args([ "logger", "-t", "prokop",
            "[warn] Prokop stop left running a sing-box process that Prokop does not own: pid=" + pid +
            ", exe=" + as_string(exe) + ", command: " + command ]);
    }
}

// The explicit stop (the user's Stop or Restart): every sing-box that is
// Prokop's goes, TERM first and KILL after `timeout` seconds, and no other
// process is signalled (UC-213). Each signal goes through
// process_identity.signal_record, which re-reads the start ticks, executable
// and command line right before it, so a PID reused since it was seen is
// never hit (UC-216). The sing-box processes of other programs are
// reported.
function stop_owned_sing_box_and_wait(timeout) {
    timeout = int(timeout || 15);
    let config_path = prokop_sing_box_config_path();
    // Seen before procd lets its instance go: then procd no longer names it.
    let tracked = owned_sing_box_processes(config_path);
    if (!drop_sing_box_service()) {
        command_success_from_args([ "logger", "-t", "prokop", "[fatal] Prokop stop failed: procd did not drop the sing-box service" ]);
        return false;
    }

    for (let round = 0; round <= timeout + 5; round++) {
        for (let pid, record in owned_sing_box_processes(config_path))
            tracked[pid] = record;
        let live = {};
        for (let pid, record in tracked)
            if (process_identity.matches_record(record, "sing-box", record.argv, true, true) != "")
                live[pid] = record;
        tracked = live;
        if (length(live) == 0 && sing_box_service_pid_runtime() <= 0) {
            log_unowned_sing_box_processes(live);
            return true;
        }
        for (let pid, record in live)
            process_identity.signal_record(record, "sing-box", record.argv, true, round < timeout ? "TERM" : "KILL");
        command_success_from_args([ "sleep", "1" ]);
    }

    command_success_from_args([ "logger", "-t", "prokop", "[fatal] Prokop stop failed: its sing-box processes did not exit: " +
        join(", ", keys(tracked)) + ", procd pid " + as_string(sing_box_service_pid_runtime()) ]);
    log_unowned_sing_box_processes(tracked);
    return false;
}

function sing_box_service_stable(min_age) {
    min_age = int(min_age || 2);

    let pid = sing_box_service_pid_runtime();
    if (pid <= 0 || !pid_is_sing_box(pid))
        return false;

    let age = process_age_seconds(pid);
    return age != null && age >= min_age;
}

// The table is only tested for presence: -t leaves out the set contents,
// which the UI state poll would otherwise list every second (UC-147).
function prokop_runtime_network_configured(rt_table, nft_table, mark) {
    return command_success_from_args([ "nft", "-t", "list", "table", "inet", nft_table ]) &&
        command_success_from_args([ "ucode", "-L", LIB_DIR, LIB_DIR + "/nft/apply.uc", "tproxy-route-rule-present", rt_table, mark ]);
}

function sing_box_runtime_ports_ready() {
    return netstat.sing_box_standard_ports_listening(
        command_output_from_args([ "netstat", "-ln" ]),
        SB_DNS_INBOUND_ADDRESS,
        SB_TPROXY_INBOUND_PORT,
        SB_TPROXY_INBOUND6_ADDRESS,
        require("core.ipv6").available()
    );
}

function sing_box_clash_api_ready() {
    // diagnostics/runtime owns address and authentication construction so a
    // readiness probe never exposes the configured API secret in logs.
    return command_success_from_args([
        "ucode", "-L", LIB_DIR, DIAGNOSTICS_RUNTIME_UC, "clash-api-ready"
    ]);
}

function single_ready_sing_box_runtime() {
    return sing_box_current_owned_service_runtime() &&
        sing_box_runtime_ports_ready() && sing_box_clash_api_ready();
}

function prokop_running(rt_table, nft_table, mark) {
    return single_ready_sing_box_runtime() &&
        prokop_runtime_network_configured(rt_table, nft_table, mark);
}

function prokop_stably_running(rt_table, nft_table, mark, min_age) {
    return sing_box_current_owned_service_runtime() && sing_box_service_stable(min_age) &&
        sing_box_runtime_ports_ready() && sing_box_clash_api_ready() &&
        prokop_runtime_network_configured(rt_table, nft_table, mark);
}

function stop_requested() {
    return fs.stat(STOP_REQUESTED_FILE) != null;
}

// A started sing-box is ready once it is the sole owned procd process and
// its DNS and TPROXY listeners and the Clash API answer. Work that starts
// sing-box under reload.lock (a subscription update) starts its workers
// only after that; a stop request ends the wait at once.
function wait_single_ready_sing_box_runtime(timeout) {
    timeout = int(timeout || 15);
    while (true) {
        if (stop_requested())
            return false;
        if (single_ready_sing_box_runtime())
            return true;
        if (timeout <= 0)
            return false;
        command_success_from_args([ "sleep", "1" ]);
        timeout--;
    }
}

// Everything the UI state poll needs from this module in one process: the
// same answers as prokop-stably-running, sing-box-service-stable,
// sing-box-process-conflict and owned-sing-box-process-count, with one
// procd query instead of five (optimization 1 of the 2026-10-04 audit).
function write_ui_runtime_state(rt_table, nft_table, mark, min_age) {
    let prokop = prokop_stably_running(rt_table, nft_table, mark, min_age);
    print(sprintf("%J\n", {
        prokop_running: prokop,
        sing_box_running: prokop || sing_box_service_stable(min_age),
        process_conflict: sing_box_process_conflict(),
        owned_sing_box_processes: prokop ? 1 : length(owned_sing_box_processes(prokop_sing_box_config_path()))
    }));
}

// Whether work that holds reload.lock (a subscription update, a DNS-failover
// apply) may still start sing-box and its workers (UC-012). Not after an
// explicit stop: the stop waits for reload.lock only for a bounded time, and
// the holder must not bring the runtime back once it is released. Not while
// Prokop is down either: start and reload hold reload.lock, so under it a
// missing production nft table means a stopped or failed runtime, and a lone
// sing-box without it is no Prokop runtime. The listing omits set contents,
// which can be large. Once the holder has taken sing-box down, only a stop
// request can take the runtime away under the lock: it checks stop-requested.
function runtime_apply_allowed(nft_table) {
    if (stop_requested())
        return false;
    return command_success_from_args([ "nft", "-t", "list", "table", "inet", as_string(nft_table || "ProkopTable") ]);
}

function wait_prokop_stable_start(rt_table, nft_table, mark, min_age, timeout) {
    timeout = int(timeout || 8);
    while (timeout > 0) {
        if (prokop_stably_running(rt_table, nft_table, mark, min_age))
            return true;

        command_success_from_args([ "sleep", "1" ]);
        timeout--;
    }

    return prokop_stably_running(rt_table, nft_table, mark, min_age);
}

function whitespace_fields(value) {
    value = as_string(value);
    let result = [];
    for (let item in split(trim(value), /[ \t\r\n]+/))
        if (item != "")
            push(result, item);
    return result;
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

function list_option(section, key, fallback) {
    let value = object_or_empty(section)[key];
    if (type(value) == "array")
        return value;

    value = trim(as_string(value));
    if (value != "")
        return split(value, /[ \t\r\n]+/);

    fallback = as_string(fallback);
    return fallback == "" ? [] : [ fallback ];
}

function bool_option(section, key, fallback) {
    return arg_bool(option(section, key, fallback ? "1" : "0"));
}

function bool_value(value) {
    return arg_bool(value) ? "1" : "0";
}

function bool_option_value(section, key, fallback) {
    return bool_option(section, key, fallback) ? "1" : "0";
}

function section_name(section) {
    return as_string(object_or_empty(section)[".name"]);
}

function str_startswith(value, prefix) {
    value = as_string(value);
    prefix = as_string(prefix);
    return substr(value, 0, length(prefix)) == prefix;
}

function reference_is_remote(value) {
    return str_startswith(value, "http://") || str_startswith(value, "https://");
}

function list_has_remote_references(value) {
    for (let item in whitespace_fields(value))
        if (reference_is_remote(item))
            return true;
    return false;
}

function community_service_has_subnet_list(value) {
    return rule_config.community_service_has_subnet_list(value);
}

function filter_community_subnet_lists(value) {
    print(rule_config.filter_community_subnet_lists_value(value), "\n");
}

function has_community_subnet_list(value) {
    return rule_config.has_community_subnet_list(value);
}

function rule_has_list_update_source(enabled, action, community_lists, remote_domain_lists, remote_subnet_lists, rule_set_with_subnets, domain_ip_lists) {
    if (!arg_bool(enabled))
        return false;
    if (as_string(action) == "dns")
        return list_has_remote_references(domain_ip_lists);

    return (
        has_community_subnet_list(community_lists) ||
        as_string(remote_domain_lists) != "" ||
        as_string(remote_subnet_lists) != "" ||
        as_string(rule_set_with_subnets) != "" ||
        list_has_remote_references(domain_ip_lists)
    );
}

function rule_has_nft_list_update_source(enabled, action, community_lists, remote_subnet_lists, rule_set_with_subnets, domain_ip_lists) {
    if (!arg_bool(enabled) || as_string(action) == "dns")
        return false;

    return (
        has_community_subnet_list(community_lists) ||
        as_string(remote_subnet_lists) != "" ||
        as_string(rule_set_with_subnets) != "" ||
        list_has_remote_references(domain_ip_lists)
    );
}

function rule_has_subscription_update_source(is_subscription_proxy, subscription_update_interval) {
    return arg_bool(is_subscription_proxy) && as_string(subscription_update_interval) != "";
}

function duration_to_seconds_value(value) {
    let rest = as_string(value);
    if (rest == "")
        return null;

    let total = 0.0;
    let multipliers = {
        ns: 0.000000001,
        us: 0.000001,
        ms: 0.001,
        s: 1,
        m: 60,
        h: 3600,
        d: 86400
    };

    while (rest != "") {
        let matched = match(rest, /^([0-9]+(\.[0-9]+)?)(ns|us|ms|s|m|h|d)/);
        if (!matched)
            return null;

        let token = as_string(matched[0]);
        let amount = matched[1] * 1;
        let unit = matched[3];
        total += amount * multipliers[unit];
        rest = substr(rest, length(token));
    }

    return total <= 0 ? null : int(total + 0.5);
}

function download_via_proxy_option_for_purpose(purpose) {
    purpose = as_string(purpose || "lists");
    if (purpose == "lists")
        return "download_lists_via_proxy";
    if (purpose == "components")
        return "download_components_via_proxy";
    return "";
}

function download_via_proxy_enabled(settings, purpose) {
    let enabled_option = download_via_proxy_option_for_purpose(purpose);
    return enabled_option != "" && bool_option(settings, enabled_option, false);
}

function signature_add_value(body, key, value) {
    return body + "[" + as_string(key) + "]\n" + as_string(value) + "\n";
}

// Devices by MAC (core/ip.uc): only when a rule has them, so the signature
// of every other configuration stays as it was.
function signature_add_device_macs(body, prefix, section) {
    for (let key in [ "source_ip_cidr", "excluded_source_ip_cidr" ]) {
        let macs = rule_conditions.device_values(section, key).macs;
        if (length(macs) > 0)
            body = signature_add_value(body, prefix + "." + key + ".mac", join(",", macs));
    }
    return body;
}

function signature_hash(body) {
    let path = trim(command_output_from_args([ "mktemp" ]));
    if (path == "")
        return "";

    if (!write_text_file(path, body)) {
        unlink_file(path);
        return "";
    }

    let hash_line = command_output_from_args([ "md5sum", path ]);
    unlink_file(path);
    hash_line = trim(hash_line);

    return length(hash_line) >= 32 ? substr(hash_line, 0, 32) : "";
}

function print_signature_hash(body) {
    let hash = signature_hash(body);
    if (hash == "")
        return false;

    print(hash, "\n");
    return true;
}

function dont_touch_dhcp_value(settings) {
    return bool_option(settings, "dont_touch_dhcp", false) ? "1" : "0";
}

function service_trigger_signature_body(settings) {
    let enabled = bool_option(settings, "enable_badwan_interface_monitoring", false);
    let body = signature_add_value("", "settings.enable_badwan_interface_monitoring", enabled ? "1" : "0");

    if (enabled) {
        body = signature_add_value(body, "settings.badwan_monitored_interfaces", option(settings, "badwan_monitored_interfaces", ""));
        body = signature_add_value(body, "settings.badwan_reload_delay", option(settings, "badwan_reload_delay", "2000"));
    }

    return body;
}

function normalize_detect_server_country_method(value) {
    value = as_string(value);
    if (value == "country_is")
        return "country_is";
    return "flag_emoji";
}

function dnsmasq_signature_body(settings, dnsmasq, legacy_dnsmasq_present, sections) {
    let body = require("config.native").signature(sections);

    body = signature_add_value(body, "settings.dont_touch_dhcp", dont_touch_dhcp_value(settings));
    body = signature_add_value(body, "dhcp.@dnsmasq[0].server", option(dnsmasq, "server", ""));
    body = signature_add_value(body, "dhcp.@dnsmasq[0].noresolv", option(dnsmasq, "noresolv", ""));
    body = signature_add_value(body, "dhcp.@dnsmasq[0].cachesize", option(dnsmasq, "cachesize", ""));
    body = signature_add_value(body, "dhcp.@dnsmasq[0].prokop_server", option(dnsmasq, "prokop_server", ""));
    body = signature_add_value(body, "dhcp.@dnsmasq[0].prokop_noresolv", option(dnsmasq, "prokop_noresolv", ""));
    body = signature_add_value(body, "dhcp.@dnsmasq[0].prokop_cachesize", option(dnsmasq, "prokop_cachesize", ""));
    body = signature_add_value(body, "dhcp.prokop.present", arg_bool(legacy_dnsmasq_present) ? "1" : "0");

    return body;
}

function settings_update_interval(settings) {
    settings = object_or_empty(settings);

    if (!bool_option(settings, "list_update_enabled", true))
        return "";

    let value = option(settings, "update_interval", "1d");
    return value != "" ? value : "1d";
}

function settings_component_update_check_interval(settings) {
    settings = object_or_empty(settings);

    if (!bool_option(settings, "component_update_check_enabled", false))
        return "";

    let value = option(settings, "component_update_check_interval", "1d");
    return value != "" ? value : "1d";
}

function section_rule_ports_csv(section) {
    return rule_config.rule_ports_csv_value(option(section, "ports", ""), option(section, "ports_text", ""));
}

function combined_domain_condition_text(section) {
    if (type(object_or_empty(section)["domain"]) != "array") {
        let value = option(section, "domain", "");
        if (value != "")
            return value;
    }

    return option(section, "domain_suffix_text", "");
}

function section_rule_condition_csv(section, key, kind) {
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

// A subscription section deferred at start is rejected by sing-box and
// captured by nft while the kill-switch protects it (singbox/generator.uc,
// nft/apply.uc; UC-192); turning the option on or off there changes both.
// Only then: elsewhere the kill-switch needs no runtime reload.
function deferred_section_rejected(section) {
    return connections.is_connections_action(option(section, "action", "")) &&
        length(connections.subscription_urls(section)) > 0 && bool_option(section, "kill_switch", false);
}

function nft_runtime_signature_body(settings, sections) {
    let body = require("config.alice").signature_body(settings, signature_add_value, "");
    if (bool_option(settings, "gaming_enabled", false)) {
        body = signature_add_value(body, "settings.gaming_enabled", "1");
        body = signature_add_value(body, "settings.gaming_ips", option(settings, "gaming_ips", ""));
        body = signature_add_value(body, "settings.gaming_section", option(settings, "gaming_section", ""));
    }

    body = signature_add_value(body, "settings.source_network_interfaces", option(settings, "source_network_interfaces", "br-lan"));
    body = signature_add_value(body, "settings.exclude_ntp", bool_option(settings, "exclude_ntp", false) ? "1" : "0");
    body = signature_add_value(body, "settings.intercept_client_dns", connections.client_dns_intercept_enabled(settings, sections) ? "1" : "0");
    let dns_excluded = connections.client_dns_intercept_exclusions(settings);
    body = signature_add_value(body, "settings.intercept_client_dns_exclude", join(",", [ ...dns_excluded.v4, ...dns_excluded.v6 ]));
    // The DPI queue rules take the first packets of a connection, as many
    // as each rule's strategy needs (nft/apply.uc): a strategy change can
    // change its rules. Absent while off, as before the option existed.
    let first_packets = queue_limit.enabled_value(option(settings, "nfqws_first_packets", "0"));
    if (first_packets)
        body = signature_add_value(body, "settings.nfqws_first_packets", "1");

    for (let section in sections) {
        section = object_or_empty(section);
        let name = section_name(section);
        if (name == "" || !bool_option(section, "enabled", true))
            continue;

        let action = option(section, "action", "");
        body = signature_add_value(body, "rule." + name + ".action", action);
        if (section.dns_mode == "native")
            body = signature_add_value(body, "rule." + name + ".native", require("config.native").nft_signature(section));
        if (first_packets && queue_limit.kind_of(action) != null)
            body = signature_add_value(body, "rule." + name + ".queue_limits", queue_limit.describe(queue_limit.section_limits(action, section)));
        if (action == "dns") {
            body = signature_add_value(body, "rule." + name + ".source_ip_cidr", section_rule_condition_csv(section, "source_ip_cidr", "subnets"));
            body = signature_add_device_macs(body, "rule." + name, section);
            let excluded_sources = section_rule_condition_csv(section, "excluded_source_ip_cidr", "subnets");
            if (excluded_sources != "")
                body = signature_add_value(body, "rule." + name + ".excluded_source_ip_cidr", excluded_sources);
            body = signature_add_value(body, "rule." + name + ".source_aware_dns", connections.has_dns_matchers(section) ? "1" : "0");
            body = signature_add_value(body, "rule." + name + ".fully_routed_ips", option(section, "fully_routed_ips", ""));
            continue;
        }
        body = signature_add_value(body, "rule." + name + ".ip_cidr", section_rule_condition_csv(section, "ip_cidr", "subnets"));
        body = signature_add_value(body, "rule." + name + ".source_ip_cidr", section_rule_condition_csv(section, "source_ip_cidr", "subnets"));
        body = signature_add_device_macs(body, "rule." + name, section);
        let excluded_sources = section_rule_condition_csv(section, "excluded_source_ip_cidr", "subnets");
        if (excluded_sources != "")
            body = signature_add_value(body, "rule." + name + ".excluded_source_ip_cidr", excluded_sources);
        body = signature_add_value(body, "rule." + name + ".source_aware_dns", connections.has_dns_matchers(section) ? "1" : "0");
        body = signature_add_value(body, "rule." + name + ".ports", section_rule_ports_csv(section));
        body = signature_add_value(body, "rule." + name + ".fully_routed_ips", option(section, "fully_routed_ips", ""));
        body = signature_add_value(body, "rule." + name + ".community_subnet_lists", rule_config.filter_community_subnet_lists_value(connections.community_lists_value(section)));
        body = signature_add_value(body, "rule." + name + ".remote_subnet_lists", option(section, "remote_subnet_lists", ""));
        body = signature_add_value(body, "rule." + name + ".rule_set_with_subnets", connections.rule_sets_with_subnets_value(section));
        body = signature_add_value(body, "rule." + name + ".domain_ip_lists", option(section, "domain_ip_lists", ""));
        if (deferred_section_rejected(section))
            body = signature_add_value(body, "rule." + name + ".deferred_rejected", "1");
    }

    return body;
}

function section_subscription_update_interval(section) {
    let result = "";
    let result_seconds = 0;

    for (let entry in connections.subscription_urls(section)) {
        if (!connections.subscription_update_enabled(section, entry))
            continue;

        let value = connections.subscription_update_interval(section, entry);
        if (value == "")
            value = "4h";
        let seconds = duration_to_seconds_value(value);
        if (result == "" || (seconds != null && (result_seconds == 0 || seconds < result_seconds))) {
            result = value;
            result_seconds = seconds == null ? 0 : seconds;
        }
    }

    return result;
}

function connection_urls_signature(section) {
    return sprintf("%J", connections.connection_urls(section));
}

function subscription_urls_signature(section) {
    let result = [];
    for (let entry in connections.subscription_urls(section)) {
        push(result, {
            url: entry,
            subscription_update_enabled: connections.subscription_update_enabled(section, entry) ? "1" : "0",
            subscription_update_interval: connections.subscription_update_interval(section, entry),
            download_via_proxy_section: connections.subscription_download_section(section, entry),
            auto_user_agent: connections.subscription_auto_user_agent(section, entry) ? "1" : "0",
            user_agent: connections.subscription_user_agent(section, entry),
            auto_hwid: connections.subscription_auto_hwid(section, entry) ? "1" : "0",
            hwid: connections.subscription_hwid(section, entry),
            show_dashboard_metadata: connections.subscription_dashboard_metadata_enabled(section, entry) ? "1" : "0",
            prefix_nodes: connections.subscription_prefix_nodes(section, entry) ? "1" : "0",
            node_prefix: connections.subscription_node_prefix(section, entry),
            include_urltest_groups: connections.subscription_include_urltest_groups(section, entry) ? "1" : "0",
            hide_urltest_group_outbounds: connections.subscription_hide_urltest_group_outbounds(section, entry) ? "1" : "0",
            hide_detour_outbounds: connections.subscription_hide_detour_outbounds(section, entry) ? "1" : "0"
        });
        // C11: only a source with custom headers carries them, so the
        // signature of every other configuration stays as it was.
        let headers = connections.subscription_headers(section, entry);
        if (length(headers) > 0)
            result[length(result) - 1].headers = headers;
        // R6: likewise only a limit other than the default.
        let max_nodes = connections.subscription_max_nodes(section, entry);
        if (max_nodes != connections.SUBSCRIPTION_MAX_NODES_DEFAULT)
            result[length(result) - 1].max_nodes = "" + max_nodes;
    }
    return sprintf("%J", result);
}

function interfaces_signature(section) {
    let result = [];
    for (let entry in connections.interfaces(section)) {
        push(result, {
            name: entry,
            domain_resolver_enabled: connections.interface_domain_resolver_enabled(section, entry) ? "1" : "0",
            domain_resolver_dns_type: connections.interface_domain_resolver_dns_type(section, entry),
            domain_resolver_dns_server: connections.interface_domain_resolver_dns_server(section, entry)
        });
    }
    return sprintf("%J", result);
}

function urltests_signature(section) {
    let result = [];
    for (let entry in connections.urltests(section)) {
        push(result, {
            id: entry,
            display_name: connections.urltest_display_name(section, entry),
            check_interval: connections.urltest_check_interval(section, entry),
            tolerance: connections.urltest_tolerance(section, entry),
            testing_url: connections.urltest_testing_url(section, entry),
            idle_timeout: connections.urltest_idle_timeout(section, entry),
            interrupt_exist_connections: connections.urltest_interrupt_exist_connections(section, entry) ? "1" : "0",
            pin_dashboard: connections.urltest_pin_dashboard(section, entry) ? "1" : "0",
            filter_mode: connections.urltest_filter_mode(section, entry),
            detect_server_country: connections.urltest_detect_server_country(section, entry),
            include_countries: connections.urltest_include_countries(section, entry),
            include_outbounds: connections.urltest_include_outbounds(section, entry),
            include_regex: connections.urltest_include_regex(section, entry),
            exclude_countries: connections.urltest_exclude_countries(section, entry),
            exclude_outbounds: connections.urltest_exclude_outbounds(section, entry),
            exclude_regex: connections.urltest_exclude_regex(section, entry)
        });
    }
    return sprintf("%J", result);
}

function priority_groups_signature(section) {
    let result = [];
    for (let group_id in connections.priority_groups(section)) {
        let levels = [];
        for (let level_id in connections.priority_levels(group_id)) {
            push(levels, {
                id: level_id,
                display_name: connections.priority_level_display_name(group_id, level_id),
                order: connections.priority_level_order(group_id, level_id),
                direct: connections.priority_level_direct(group_id, level_id) ? "1" : "0",
                filter_mode: connections.priority_level_filter_mode(group_id, level_id),
                detect_server_country: connections.priority_level_detect_server_country(group_id, level_id),
                include_countries: connections.priority_level_include_countries(group_id, level_id),
                include_outbounds: connections.priority_level_include_outbounds(group_id, level_id),
                include_regex: connections.priority_level_include_regex(group_id, level_id),
                exclude_countries: connections.priority_level_exclude_countries(group_id, level_id),
                exclude_outbounds: connections.priority_level_exclude_outbounds(group_id, level_id),
                exclude_regex: connections.priority_level_exclude_regex(group_id, level_id)
            });
        }

        push(result, {
            id: group_id,
            display_name: connections.priority_group_display_name(section, group_id),
            health_url: connections.priority_group_health_url(section, group_id),
            active_check_interval: connections.priority_group_active_check_interval(section, group_id),
            check_timeout: connections.priority_group_check_timeout(section, group_id),
            recovery_check_interval: connections.priority_group_recovery_check_interval(section, group_id),
            pick_fastest: connections.priority_group_pick_fastest(section, group_id) ? "1" : "0",
            switch_to_faster_same_priority: connections.priority_group_switch_to_faster_same_priority(section, group_id) ? "1" : "0",
            fastest_check_interval: connections.priority_group_fastest_check_interval(section, group_id),
            interrupt_exist_connections: connections.priority_group_interrupt_exist_connections(section, group_id) ? "1" : "0",
            pin_dashboard: connections.priority_group_pin_dashboard(section, group_id) ? "1" : "0",
            levels
        });
        // C15: only a group that checks payload carries it, so the signature
        // of every other configuration stays as it was.
        if (connections.priority_group_payload_check(section, group_id))
            result[length(result) - 1].payload_check = "1";
    }
    return sprintf("%J", result);
}

function section_is_subscription_proxy(section) {
    return bool_option(section, "enabled", true) &&
        connections.is_connections_action(option(section, "action", "")) &&
        length(connections.subscription_urls(section)) > 0;
}

function section_urltest_check_interval(section) {
    let urltests = connections.urltests(section);
    if (length(urltests) == 0)
        return "";

    let result = "";
    let result_seconds = 0;
    for (let urltest_id in urltests) {
        let value = connections.urltest_check_interval(section, urltest_id);
        if (value == "")
            value = "3m";
        let seconds = duration_to_seconds_value(value);
        if (result == "" || (seconds != null && (result_seconds == 0 || seconds < result_seconds))) {
            result = value;
            result_seconds = seconds == null ? 0 : seconds;
        }
    }

    return result;
}

function append_list_update_signature_body(body, section) {
    let name = section_name(section);
    if (name == "" || !bool_option(section, "enabled", true))
        return body;

    // This signature deliberately describes only the identity and composition
    // of list sources.  Local routing conditions (action, ports, interfaces,
    // source/excluded addresses and section order) are handled by the sing-box
    // and nft signatures and must not cause network list updates.
    body = signature_add_value(body, "lists." + name + ".community_lists", connections.community_lists_value(section));
    body = signature_add_value(body, "lists." + name + ".remote_domain_lists", option(section, "remote_domain_lists", ""));
    body = signature_add_value(body, "lists." + name + ".remote_subnet_lists", option(section, "remote_subnet_lists", ""));
    body = signature_add_value(body, "lists." + name + ".rule_set", connections.rule_sets_value(section));
    body = signature_add_value(body, "lists." + name + ".rule_set_with_subnets", connections.rule_sets_with_subnets_value(section));
    body = signature_add_value(body, "lists." + name + ".domain_ip_lists", option(section, "domain_ip_lists", ""));

    return body;
}

function list_update_signature_body(sections) {
    let body = "";
    let by_name = {};

    // UCI section order affects rule priority, but not which remote objects
    // have to be downloaded. Keep source detection stable across reordering.
    for (let section in sections) {
        section = object_or_empty(section);
        let name = section_name(section);
        if (name != "")
            by_name[name] = section;
    }
    for (let name in sort(keys(by_name)))
        body = append_list_update_signature_body(body, by_name[name]);

    return body;
}

function cron_signature_body(settings, sections) {
    let body = signature_add_value("", "settings.update_interval", settings_update_interval(settings));
    body = signature_add_value(body, "settings.component_update_check_interval", settings_component_update_check_interval(settings));

    for (let section in sections)
        body = append_list_update_signature_body(body, object_or_empty(section));

    for (let section in sections) {
        section = object_or_empty(section);
        if (!section_is_subscription_proxy(section))
            continue;

        let name = section_name(section);
        body = signature_add_value(body, "subscription." + name + ".subscription_urls", subscription_urls_signature(section));
        body = signature_add_value(body, "subscription." + name + ".subscription_update_interval", section_subscription_update_interval(section));
    }

    return body;
}

function urltest_enabled_sections_value(sections) {
    let result = [];

    for (let section in sections) {
        section = object_or_empty(section);
        if (bool_option(section, "enabled", true) &&
            connections.is_connections_action(option(section, "action", "")) &&
            length(connections.urltests(section)) > 0)
            push(result, section_name(section));
    }

    return join(" ", result);
}

function print_urltest_enabled_sections(sections) {
    print(urltest_enabled_sections_value(sections), "\n");
}

function sing_box_signature_has_remote_ruleset_sources(sections) {
    for (let section in sections) {
        section = object_or_empty(section);
        if (!bool_option(section, "enabled", true))
            continue;

        if (length(connections.community_lists(section)) > 0 ||
            list_has_remote_references(connections.rule_sets_value(section)) ||
            list_has_remote_references(connections.rule_sets_with_subnets_value(section)))
            return true;
    }

    return false;
}

function sing_box_signature_enabled_action_index(sections, target_section, action) {
    let result = 0;
    target_section = as_string(target_section);
    action = as_string(action);

    for (let section in sections) {
        section = object_or_empty(section);
        if (section_name(section) == "" ||
            !bool_option(section, "enabled", true) ||
            option(section, "action", "") != action)
            continue;

        result++;
        if (section_name(section) == target_section)
            return result;
    }

    return 0;
}

function signature_add_mixed_proxy_body(body, section, prefix) {
    let mixed_proxy_enabled = bool_option_value(section, "mixed_proxy_enabled", false);
    body = signature_add_value(body, prefix + ".mixed_proxy_enabled", mixed_proxy_enabled);

    if (mixed_proxy_enabled == "1") {
        body = signature_add_value(body, prefix + ".mixed_proxy_port", option(section, "mixed_proxy_port", ""));
        let auth_enabled = bool_option_value(section, "mixed_proxy_auth_enabled", false);
        body = signature_add_value(body, prefix + ".mixed_proxy_auth_enabled", auth_enabled);
        if (auth_enabled == "1") {
            body = signature_add_value(body, prefix + ".mixed_proxy_username", option(section, "mixed_proxy_username", ""));
            body = signature_add_value(body, prefix + ".mixed_proxy_password", option(section, "mixed_proxy_password", ""));
        }
    }

    return body;
}

function signature_add_outbound_detour_body(body, section, prefix) {
    let outbound_detour_enabled = bool_option_value(section, "outbound_detour_enabled", false);
    body = signature_add_value(body, prefix + ".outbound_detour_enabled", outbound_detour_enabled);

    if (outbound_detour_enabled == "1")
        body = signature_add_value(body, prefix + ".outbound_detour_section", option(section, "outbound_detour_section", ""));

    return body;
}

function append_sing_box_rule_signature_body(body, section, sections) {
    section = object_or_empty(section);
    let name = section_name(section);
    if (name == "" || !bool_option(section, "enabled", true))
        return body;

    let action = option(section, "action", "");
    if (action == "")
        return body;

    let prefix = "rule." + name;
    body = signature_add_value(body, prefix + ".action", action);

    if (connections.is_connections_action(action)) {
        body = signature_add_value(body, prefix + ".connection_urls", connection_urls_signature(section));
        body = signature_add_value(body, prefix + ".subscription_urls", subscription_urls_signature(section));
        body = signature_add_value(body, prefix + ".interfaces", interfaces_signature(section));
        body = signature_add_value(body, prefix + ".outbound_jsons", option(section, "outbound_jsons", ""));
        body = signature_add_value(body, prefix + ".legacy_interface", option(section, "interface", ""));
        body = signature_add_value(body, prefix + ".legacy_outbound_json", option(section, "outbound_json", ""));
        body = signature_add_value(body, prefix + ".urltests", urltests_signature(section));
        body = signature_add_value(body, prefix + ".priority_groups", priority_groups_signature(section));
        // Read by the pin guard worker from the section cache, which a
        // reload rewrites; only when on, so other rules keep their signature.
        if (bool_option_value(section, "pin_guard", false) == "1")
            body = signature_add_value(body, prefix + ".pin_guard", "1");
        // Include the domain set so a package update that changes it also
        // refreshes sing-box and the saved kill-switch DNS protection.
        if (section.dns_mode == "native")
            body = signature_add_value(body, prefix + ".dns_mode", require("config.native").nft_signature(section));
        let privacy_domains = section.ai_privacy ? require("config.ai_privacy").domains(section) : [];
        if (length(privacy_domains))
            body = signature_add_value(body, prefix + ".ai_privacy", join(",", privacy_domains));
        // Issue #8: the node probe adds a selector and an inbound; only when
        // on, so other rules keep their signature.
        if (option(section, "scenario_group", "") != "")
            body = signature_add_value(body, prefix + ".scenario_group", option(section, "scenario_group", ""));
        if (bool_option_value(section, "node_probe", false) == "1")
            body = signature_add_value(body, prefix + ".node_probe", "1");
        // Issue #10: the application check of the rule, read by the Priority
        // and pin guard workers from the section cache; only when on.
        let app_check_mode = lc(trim(option(section, "app_check", "off")));
        if (app_check_mode == "observe" || app_check_mode == "enforce") {
            body = signature_add_value(body, prefix + ".app_check", app_check_mode);
            for (let name in [ "app_check_url", "app_check_expect", "app_check_min_bytes", "app_check_max_time" ])
                body = signature_add_value(body, prefix + "." + name, option(section, name, ""));
            if (option(section, "app_check_stable", "0") == "1")
                for (let key in [ "stable", "failures", "recovery", "interval", "hold", "quarantine", "switches", "max_bytes" ])
                    body = signature_add_value(body, prefix + ".app_check_" + key, option(section, "app_check_" + key, ""));
        }
        body = signature_add_value(body, prefix + ".urltest_enabled", bool_option_value(section, "urltest_enabled", false));
        body = signature_add_value(body, prefix + ".detect_server_country", normalize_detect_server_country_method(option(section, "detect_server_country", "flag_emoji")));
        body = signature_add_value(body, prefix + ".urltest_check_interval", section_urltest_check_interval(section));
        body = signature_add_value(body, prefix + ".urltest_tolerance", option(section, "urltest_tolerance", "50"));
        body = signature_add_value(body, prefix + ".urltest_testing_url", option(section, "urltest_testing_url", "https://www.gstatic.com/generate_204"));
        body = signature_add_value(body, prefix + ".urltest_filter_mode", option(section, "urltest_filter_mode", "disabled"));
        body = signature_add_value(body, prefix + ".urltest_exclude_countries", option(section, "urltest_exclude_countries", ""));
        body = signature_add_value(body, prefix + ".urltest_include_countries", option(section, "urltest_include_countries", ""));
        body = signature_add_value(body, prefix + ".urltest_exclude_outbounds", option(section, "urltest_exclude_outbounds", ""));
        body = signature_add_value(body, prefix + ".urltest_exclude_regex", option(section, "urltest_exclude_regex", ""));
        body = signature_add_value(body, prefix + ".urltest_include_outbounds", option(section, "urltest_include_outbounds", ""));
        body = signature_add_value(body, prefix + ".urltest_include_regex", option(section, "urltest_include_regex", ""));
        body = signature_add_value(body, prefix + ".subscription_update_interval", section_subscription_update_interval(section));
        body = signature_add_outbound_detour_body(body, section, prefix);
        body = signature_add_mixed_proxy_body(body, section, prefix);
        body = signature_add_value(body, prefix + ".resolve_real_ip_for_routing", bool_option_value(section, "resolve_real_ip_for_routing", false));
        if (deferred_section_rejected(section))
            body = signature_add_value(body, prefix + ".deferred_rejected", "1");
    }
    else if (action == "byedpi") {
        body = signature_add_value(body, prefix + ".byedpi_index", sing_box_signature_enabled_action_index(sections, name, "byedpi"));
        body = signature_add_mixed_proxy_body(body, section, prefix);
        body = signature_add_value(body, prefix + ".resolve_real_ip_for_routing", "1");
    }
    else if (action == "zapret" || action == "zapret2") {
        body = signature_add_mixed_proxy_body(body, section, prefix);
    }
    else if (action == "singbox_dpi") {
        // The TLS options its route rules carry (singbox/dpi.uc).
        for (let key in [ "singbox_dpi_fragment", "singbox_dpi_fragment_fallback_delay",
                "singbox_dpi_spoof_sni", "singbox_dpi_spoof_method" ])
            body = signature_add_value(body, prefix + "." + key, option(section, key, ""));
    }
    else if (action == "dns") {
        body = signature_add_value(body, prefix + ".dns_type", option(section, "dns_type", "udp"));
        body = signature_add_value(body, prefix + ".dns_server", option(section, "dns_server", ""));
        body = signature_add_value(body, prefix + ".dns_detour_enabled", bool_option_value(section, "dns_detour_enabled", false));
        if (bool_option(section, "dns_detour_enabled", false))
            body = signature_add_value(body, prefix + ".dns_detour_section", option(section, "dns_detour_section", ""));
    }

    body = signature_add_value(body, prefix + ".domain", section_rule_condition_csv(section, "domain", "domains"));
    body = signature_add_value(body, prefix + ".domain_suffix", section_rule_condition_csv(section, "domain_suffix", "domains"));
    body = signature_add_value(body, prefix + ".domain_keyword", section_rule_condition_csv(section, "domain_keyword", "generic"));
    body = signature_add_value(body, prefix + ".domain_regex", section_rule_condition_csv(section, "domain_regex", "generic"));
    if (action != "dns")
        body = signature_add_value(body, prefix + ".ip_cidr", section_rule_condition_csv(section, "ip_cidr", "subnets"));
    body = signature_add_value(body, prefix + ".source_ip_cidr", section_rule_condition_csv(section, "source_ip_cidr", "subnets"));
    body = signature_add_device_macs(body, prefix, section);
    let excluded_sources = section_rule_condition_csv(section, "excluded_source_ip_cidr", "subnets");
    if (excluded_sources != "")
        body = signature_add_value(body, prefix + ".excluded_source_ip_cidr", excluded_sources);
    if (action != "dns")
        body = signature_add_value(body, prefix + ".ports", section_rule_ports_csv(section));
    body = signature_add_value(body, prefix + ".fully_routed_ips", option(section, "fully_routed_ips", ""));
    body = signature_add_value(body, prefix + ".community_lists", connections.community_lists_value(section));
    body = signature_add_value(body, prefix + ".rule_set", connections.rule_sets_value(section));
    if (action != "dns")
        body = signature_add_value(body, prefix + ".rule_set_with_subnets", connections.rule_sets_with_subnets_value(section));
    body = signature_add_value(body, prefix + ".domain_ip_lists", option(section, "domain_ip_lists", ""));

    return body;
}

function sing_box_signature_body(settings, sections, mwan3_active) {
    settings = object_or_empty(settings);
    let body = "";

    body = require("config.alice").signature_body(settings, signature_add_value, body);
    if (bool_option(settings, "gaming_enabled", false)) {
        body = signature_add_value(body, "settings.gaming_enabled", "1");
        body = signature_add_value(body, "settings.gaming_ips", option(settings, "gaming_ips", ""));
        body = signature_add_value(body, "settings.gaming_section", option(settings, "gaming_section", ""));
    }

    // Absent means UDP, as for the runtime (singbox/dns.uc state_template),
    // the validator and LuCI (UC-088).
    body = signature_add_value(body, "settings.dns_type", option(settings, "dns_type", "udp"));
    if (bool_option(settings, "dns_mtls_enabled", false))
      for (let key in [ "dns_mtls_enabled", "dns_mtls_host", "dns_mtls_client_certificate", "dns_mtls_client_key" ])
        body = signature_add_value(body, "settings." + key, option(settings, key, ""));
    body = signature_add_value(body, "settings.dns_strategy", option(settings, "dns_strategy", "prefer_ipv4"));
    for (let value in list_option(settings, "dns_server", "77.88.8.8"))
        body = signature_add_value(body, "settings.dns_server", value);
    for (let value in list_option(settings, "bootstrap_dns_server", "77.88.8.8"))
        body = signature_add_value(body, "settings.bootstrap_dns_server", value);
    body = signature_add_value(body, "settings.dns_check_interval", option(settings, "dns_check_interval", "10s"));
    body = signature_add_value(body, "settings.dns_recovery_check_interval", option(settings, "dns_recovery_check_interval", "60s"));
    body = signature_add_value(body, "settings.dns_check_timeout", option(settings, "dns_check_timeout", "2s"));
    // Read by the DNS failover worker, which reload restarts with sing-box
    // (UC-095).
    body = signature_add_value(body, "settings.dns_failover_failure_threshold", option(settings, "dns_failover_failure_threshold", "3"));
    let dns_detour_enabled = bool_option_value(settings, "dns_detour_enabled", false);
    body = signature_add_value(body, "settings.dns_detour_enabled", dns_detour_enabled);
    if (dns_detour_enabled == "1")
        body = signature_add_value(body, "settings.dns_detour_section", option(settings, "dns_detour_section", ""));
    body = signature_add_value(body, "settings.dns_rewrite_ttl", option(settings, "dns_rewrite_ttl", "60"));
    body = signature_add_value(body, "settings.output_network_interface", common.output_network_interface(settings));
    body = signature_add_value(body, "settings.disable_quic", bool_option_value(settings, "disable_quic", true));
    if (sing_box_signature_has_remote_ruleset_sources(sections))
        body = signature_add_value(body, "settings.update_interval", settings_update_interval(settings));
    body = signature_add_value(body, "settings.cache_path", option(settings, "cache_path", "/tmp/sing-box/cache.db"));
    body = signature_add_value(body, "settings.config_path", option(settings, "config_path", ""));
    // Names the servers of subscription rules and picks the file sing-box
    // runs (singbox/providers.uc).
    body = signature_add_value(body, "settings.subscription_hot_update", bool_option_value(settings, "subscription_hot_update", false));
    body = signature_add_value(body, "settings.log_level", option(settings, "log_level", "warn"));
    body = signature_add_value(body, "settings.service_listen_address", option(settings, "service_listen_address", ""));
    body = signature_add_value(body, "settings.direct_proxy_enabled", bool_option_value(settings, "direct_proxy_enabled", false));
    body = signature_add_value(body, "settings.direct_proxy_port", option(settings, "direct_proxy_port", "2080"));
    body = signature_add_value(body, "runtime.mwan3_active", bool_value(mwan3_active));

    let enable_yacd = bool_option_value(settings, "enable_yacd", false);
    body = signature_add_value(body, "settings.enable_yacd", enable_yacd);
    if (enable_yacd == "1")
        body = signature_add_value(body, "settings.enable_yacd_wan_access", bool_option_value(settings, "enable_yacd_wan_access", false));
    // The controller secret applies with YACD off too (UC-035).
    body = signature_add_value(body, "settings.yacd_secret_key", common.clash_api_secret(settings));

    body = signature_add_value(body, "settings.download_lists_via_proxy", bool_option_value(settings, "download_lists_via_proxy", false));
    body = signature_add_value(body, "settings.download_components_via_proxy", bool_option_value(settings, "download_components_via_proxy", false));
    if (download_via_proxy_enabled(settings, "lists"))
        body = signature_add_value(body, "settings.download_lists_via_proxy_section", option(settings, "download_lists_via_proxy_section", ""));
    if (download_via_proxy_enabled(settings, "components"))
        body = signature_add_value(body, "settings.download_components_via_proxy_section", option(settings, "download_components_via_proxy_section", ""));

    // The notification inbound (singbox/generator.uc); only when it is
    // asked for, so that a configuration without it keeps its signature.
    if (bool_option_value(settings, "notify_enabled", false) == "1" &&
        bool_option_value(settings, "notify_via_proxy", false) == "1")
        body = signature_add_value(body, "settings.notify_via_proxy_section", option(settings, "notify_via_proxy_section", ""));

    for (let section in sections)
        body = append_sing_box_rule_signature_body(body, object_or_empty(section), sections);

    return body;
}

function section_action_is_enabled(section, action) {
    return section_name(section) != "" &&
        bool_option(section, "enabled", true) &&
        option(section, "action", "") == as_string(action);
}

function action_queue_signature_body(sections, action, signature_key) {
    let body = "";

    for (let section in sections) {
        section = object_or_empty(section);
        if (section_action_is_enabled(section, action))
            body = signature_add_value(body, signature_key, section_name(section));
    }

    return body;
}

function section_user_domains_for_list_type(section) {
    let list_type = option(section, "user_domain_list_type", "disabled");

    if (list_type == "dynamic")
        return option(section, "user_domains", "");
    if (list_type == "text")
        return option(section, "user_domains_text", "");
    return "";
}

function append_zapret_runtime_signature_body(body, section, signature_prefix, opt_key, normalized_opt) {
    let name = section_name(section);
    let user_domain_list_type = option(section, "user_domain_list_type", "disabled");

    body = signature_add_value(body, signature_prefix + "." + name + "." + opt_key, normalized_opt);
    body = signature_add_value(body, signature_prefix + "." + name + ".domain", section_rule_condition_csv(section, "domain", "domains"));
    body = signature_add_value(body, signature_prefix + "." + name + ".domain_suffix", section_rule_condition_csv(section, "domain_suffix", "domains"));
    body = signature_add_value(body, signature_prefix + "." + name + ".community_lists", connections.community_lists_value(section));
    body = signature_add_value(body, signature_prefix + "." + name + ".rule_set", connections.rule_sets_value(section));
    body = signature_add_value(body, signature_prefix + "." + name + ".rule_set_with_subnets", connections.rule_sets_with_subnets_value(section));
    body = signature_add_value(body, signature_prefix + "." + name + ".domain_ip_lists", option(section, "domain_ip_lists", ""));
    body = signature_add_value(body, signature_prefix + "." + name + ".user_domain_list_type", user_domain_list_type);
    body = signature_add_value(body, signature_prefix + "." + name + ".local_domain_lists", option(section, "local_domain_lists", ""));
    body = signature_add_value(body, signature_prefix + "." + name + ".remote_domain_lists", option(section, "remote_domain_lists", ""));
    body = signature_add_value(body, signature_prefix + "." + name + ".user_domains", section_user_domains_for_list_type(section));

    return body;
}

function zapret_runtime_signature_body(sections) {
    let body = "";

    for (let section in sections) {
        section = object_or_empty(section);
        if (!section_action_is_enabled(section, "zapret"))
            continue;

        body = append_zapret_runtime_signature_body(
        body,
        section,
        "zapret",
        "nfqws_opt",
            zapret_validator.strategy_or_default(option(section, "nfqws_opt", ""), ZAPRET_DEFAULT_NFQWS_OPT)
        );
    }

    return body;
}

function zapret2_runtime_signature_body(sections) {
    let body = "";

    for (let section in sections) {
        section = object_or_empty(section);
        if (!section_action_is_enabled(section, "zapret2"))
            continue;

        body = append_zapret_runtime_signature_body(
        body,
        section,
        "zapret2",
        "nfqws2_opt",
            zapret2_validator.strategy_or_default(option(section, "nfqws2_opt", ""), ZAPRET2_DEFAULT_NFQWS2_OPT)
        );
    }

    return body;
}

function enabled_action_index(sections, target_section, action) {
    let result = 0;
    target_section = as_string(target_section);
    action = as_string(action);

    for (let section in sections) {
        section = object_or_empty(section);
        if (!section_action_is_enabled(section, action))
            continue;

        result++;
        if (section_name(section) == target_section)
            return result;
    }

    return 0;
}

function byedpi_runtime_signature_body(sections) {
    let body = "";

    for (let section in sections) {
        section = object_or_empty(section);
        if (!section_action_is_enabled(section, "byedpi"))
            continue;

        let name = section_name(section);
        body = signature_add_value(body, "byedpi." + name + ".index", enabled_action_index(sections, name, "byedpi"));
        body = signature_add_value(body, "byedpi." + name + ".byedpi_cmd_opts", byedpi_validator.strategy_or_default(option(section, "byedpi_cmd_opts", ""), BYEDPI_DEFAULT_CMD_OPTS));
    }

    return body;
}

function reload_state_values_from_sources(format, settings, sections, dnsmasq, legacy_dnsmasq_present, mwan3_active_value) {
    return {
        format: as_string(format),
        service_trigger_signature: signature_hash(service_trigger_signature_body(settings)),
        dnsmasq_signature: signature_hash(dnsmasq_signature_body(settings, dnsmasq, legacy_dnsmasq_present, sections)),
        sing_box_signature: signature_hash(sing_box_signature_body(settings, sections, mwan3_active_value)),
        nft_signature: signature_hash(nft_runtime_signature_body(settings, sections)),
        zapret_queue_signature: signature_hash(action_queue_signature_body(sections, "zapret", "zapret_queue.section")),
        zapret_runtime_signature: signature_hash(zapret_runtime_signature_body(sections)),
        zapret2_queue_signature: signature_hash(action_queue_signature_body(sections, "zapret2", "zapret2_queue.section")),
        zapret2_runtime_signature: signature_hash(zapret2_runtime_signature_body(sections)),
        byedpi_runtime_signature: signature_hash(byedpi_runtime_signature_body(sections)),
        list_signature: signature_hash(list_update_signature_body(sections)),
        cron_signature: signature_hash(cron_signature_body(settings, sections)),
        urltest_enabled_sections: urltest_enabled_sections_value(sections),
        dont_touch_dhcp: dont_touch_dhcp_value(settings)
    };
}

function fixture_section_list(data, type_name) {
    type_name = as_string(type_name || "section");
    let value = object_or_empty(data)[type_name];
    if (type(value) == "array")
        return value;
    if (type(value) == "object")
        return [ value ];

    let plural = object_or_empty(data)[type_name + "s"];
    return type(plural) == "array" ? plural : [];
}

function uci_sections(type_name) {
    return uci_core.section_objects(CONFIG_NAME, type_name);
}

function mwan3_has_enabled_interface() {
    for (let section in uci_core.section_objects("mwan3", "interface"))
        if (option(section, "enabled", "0") == "1")
            return true;

    return false;
}

function mwan3_active() {
    if (!command_success_from_args([ "test", "-x", "/etc/init.d/mwan3" ]))
        return false;
    if (!command_success_from_args([ "test", "-s", "/etc/config/mwan3" ]))
        return false;
    if (!mwan3_has_enabled_interface())
        return false;

    return command_success_from_args([ "/etc/init.d/mwan3", "status" ]) ||
        command_success_from_args([ "/etc/init.d/mwan3", "enabled" ]);
}

function has_remote_sing_box_ruleset_sources_from_sections(sections) {
    for (let section in sections) {
        if (!bool_option(section, "enabled", true))
            continue;

        if (length(connections.community_lists(section)) > 0 ||
            list_has_remote_references(connections.rule_sets_value(section)) ||
            list_has_remote_references(connections.rule_sets_with_subnets_value(section)))
            return true;
    }

    return false;
}

function has_list_update_sources_from_sections(sections) {
    for (let section in sections)
        if (rule_has_list_update_source(
            bool_option(section, "enabled", true),
            option(section, "action", ""),
            connections.community_lists_value(section),
            option(section, "remote_domain_lists", ""),
            option(section, "remote_subnet_lists", ""),
            connections.rule_sets_with_subnets_value(section),
            option(section, "domain_ip_lists", "")
        ))
            return true;

    return false;
}

function has_nft_list_update_sources_from_sections(sections) {
    for (let section in sections)
        if (rule_has_nft_list_update_source(
            bool_option(section, "enabled", true),
            option(section, "action", ""),
            connections.community_lists_value(section),
            option(section, "remote_subnet_lists", ""),
            connections.rule_sets_with_subnets_value(section),
            option(section, "domain_ip_lists", "")
        ))
            return true;

    return false;
}

function has_subscription_update_sources_from_sections(sections) {
    for (let section in sections) {
        section = object_or_empty(section);
        if (section_is_subscription_proxy(section) && section_subscription_update_interval(section) != "")
            return true;
    }

    return false;
}

function fixture_sections(path) {
    let data = object_or_empty(read_json_file(path));
    connections.set_item_sections_from_data(data);
    return fixture_section_list(data);
}

function fixture_data(path) {
    let data = object_or_empty(read_json_file(path));
    connections.set_item_sections_from_data(data);
    return data;
}

function fixture_settings(data) {
    return object_or_empty(object_or_empty(data).settings);
}

function fixture_dnsmasq(data) {
    return object_or_empty(object_or_empty(data).dhcp_dnsmasq);
}

function fixture_legacy_dnsmasq_present(data) {
    return object_or_empty(data).legacy_dnsmasq_present;
}

function fixture_mwan3_active(data) {
    return arg_bool(object_or_empty(object_or_empty(data).runtime).mwan3_active);
}

function uci_settings() {
    return object_or_empty(uci_core.get_all(CONFIG_NAME, "settings"));
}

function uci_section(section_name) {
    return object_or_empty(uci_core.get_all(CONFIG_NAME, section_name));
}

function uci_dnsmasq() {
    return {
        server: uci_get("dhcp.@dnsmasq[0].server"),
        noresolv: uci_get("dhcp.@dnsmasq[0].noresolv"),
        cachesize: uci_get("dhcp.@dnsmasq[0].cachesize"),
        prokop_server: uci_get("dhcp.@dnsmasq[0].prokop_server"),
        prokop_noresolv: uci_get("dhcp.@dnsmasq[0].prokop_noresolv"),
        prokop_cachesize: uci_get("dhcp.@dnsmasq[0].prokop_cachesize")
    };
}

function current_reload_state_values(format) {
    let settings = uci_settings();
    let sections = uci_sections("section");

    return reload_state_values_from_sources(
        format,
        settings,
        sections,
        uci_dnsmasq(),
        uci_exists("dhcp.prokop"),
        mwan3_active()
    );
}

function capture_reload_state(path, format) {
    write_reload_state(path, current_reload_state_values(format || "1"));
}

function write_current_reload_state_clean(path, format, cache_dir) {
    write_reload_state(path, current_reload_state_values(format || "1"));
    cleanup_rule_condition_cache(cache_dir);
    cleanup_reload_state_snapshots(path);
}

function write_captured_reload_state(path, snapshot_path, format, cache_dir, cleanup_cache, clear_snapshot) {
    snapshot_path = as_string(snapshot_path);
    if (snapshot_path == "") {
        if (as_string(cleanup_cache) == "1")
            write_current_reload_state_clean(path, format, cache_dir);
        else
            write_reload_state(path, current_reload_state_values(format || "1"));
        return;
    }

    if (fs.stat(snapshot_path) == null)
        capture_reload_state(snapshot_path, format || "1");

    if (!copy_file(snapshot_path, path))
        exit(1);

    if (as_string(cleanup_cache) == "1")
        cleanup_rule_condition_cache(cache_dir);
    if (as_string(clear_snapshot) == "1")
        unlink_file(snapshot_path);
}

function fixture_reload_state_values(data, format) {
    data = object_or_empty(data);
    let settings = fixture_settings(data);
    let sections = fixture_section_list(data);

    return reload_state_values_from_sources(
        format,
        settings,
        sections,
        fixture_dnsmasq(data),
        fixture_legacy_dnsmasq_present(data),
        fixture_mwan3_active(data)
    );
}

let mode = ARGV[0];

if (mode == "file-first-line")
    file_first_line(ARGV[1]);
else if (mode == "get")
    read_state_value(ARGV[1], ARGV[2]);
else if (mode == "has-key")
    exit(state_has_key(ARGV[1], ARGV[2]) ? 0 : 1);
else if (mode == "time-sync-needed")
    exit(time_sync_needed(ARGV[1]) ? 0 : 1);
else if (mode == "sync-time-if-needed")
    sync_time_if_needed();
else if (mode == "mark-pending-reload")
    mark_pending_reload(ARGV[1], ARGV[2]);
else if (mode == "consume-pending-reload")
    exit(consume_pending_reload(ARGV[1]) ? 0 : 1);
else if (mode == "run-pending-reload-if-requested")
    exit(run_pending_reload_if_requested(ARGV[1], ARGV[2]) ? 0 : 1);
else if (mode == "acquire-runtime-dir-lock")
    exit(acquire_runtime_dir_lock(ARGV[1], ARGV[2]) ? 0 : 1);
else if (mode == "acquire-runtime-dir-lock-wait")
    exit(acquire_runtime_dir_lock_wait(ARGV[1], ARGV[2], ARGV[3]) ? 0 : 1);
else if (mode == "release-runtime-dir-lock")
    release_runtime_dir_lock(ARGV[1], ARGV[2]);
else if (mode == "runtime-dir-lock-owner") {
    let owner = runtime_lock.owner(ARGV[1]);
    if (owner == "")
        exit(1);
    print(owner, "\n");
}
else if (mode == "reload-sing-box-runtime")
    reload_sing_box_runtime(ARGV[1], ARGV[2], ARGV[3], ARGV[4]);
else if (mode == "stop-owned-sing-box-runtime")
    exit(stop_owned_sing_box_and_wait(ARGV[1]) ? 0 : 1);
else if (mode == "foreign-sing-box-present")
    exit(foreign_sing_box_present() ? 0 : 1);
else if (mode == "ui-runtime-state") {
    mode_memoizes_service_list = true;
    write_ui_runtime_state(ARGV[1], ARGV[2], ARGV[3], ARGV[4]);
}
else if (mode == "owned-sing-box-process-count")
    print(length(owned_sing_box_processes(prokop_sing_box_config_path())), "\n");
else if (mode == "managed-upgrade-marker-fresh")
    exit(managed_upgrade_marker_fresh(ARGV[1], ARGV[2]) ? 0 : 1);
else if (mode == "stop-managed-sing-box-runtime")
    exit(stop_managed_sing_box_and_wait(ARGV[1]) ? 0 : 1);
else if (mode == "start-managed-sing-box-runtime")
    exit(start_managed_sing_box_and_verify(ARGV[1]) ? 0 : 1);
else if (mode == "controlled-replace-managed-sing-box-runtime")
    exit(controlled_replace_managed_sing_box_runtime(ARGV[1]) ? 0 : 1);
else if (mode == "single-ready-sing-box-runtime")
    exit(single_ready_sing_box_runtime() ? 0 : 1);
else if (mode == "wait-single-ready-sing-box-runtime")
    exit(wait_single_ready_sing_box_runtime(ARGV[1]) ? 0 : 1);
else if (mode == "clear-reload-state")
    clear_reload_state(ARGV[1], ARGV[2]);
else if (mode == "remove-file")
    remove_file(ARGV[1]);
else if (mode == "capture-reload-state")
    capture_reload_state(ARGV[1], ARGV[2] || "1");
else if (mode == "write-current-reload-state-clean")
    write_current_reload_state_clean(ARGV[1], ARGV[2] || "1", ARGV[3]);
else if (mode == "write-captured-reload-state")
    write_captured_reload_state(ARGV[1], ARGV[2], ARGV[3] || "1", ARGV[4], ARGV[5], ARGV[6]);
else if (mode == "mark-reload-state-cron-unapplied")
    exit(mark_reload_state_cron_unapplied(ARGV[1]) ? 0 : 1);
else if (mode == "write-reload-state")
    write_reload_state(ARGV[1], reload_state_values_from_args(2));
else if (mode == "write-current-reload-state")
    write_reload_state(ARGV[1], current_reload_state_values(ARGV[2] || "1"));
else if (mode == "reload-state-text-fixture") {
    let data = fixture_data(ARGV[1]);
    print(reload_state_text(fixture_reload_state_values(data, ARGV[2] || "1")));
}
else if (mode == "response-success")
    exit(response_success() ? 0 : 1);
else if (mode == "stdin-first-field")
    stdin_first_field();
else if (mode == "sing-box-service-pid")
    sing_box_service_pid();
else if (mode == "sing-box-service-runtime-pid") {
    let pid = sing_box_service_pid_runtime();
    if (pid <= 0)
        exit(1);
    print(pid, "\n");
}
else if (mode == "sing-box-service-running")
    exit(sing_box_service_running() ? 0 : 1);
else if (mode == "sing-box-process-count")
    print(sing_box_process_count(), "\n");
else if (mode == "sing-box-single-owned-service-runtime")
    exit(sing_box_single_owned_service_runtime() ? 0 : 1);
else if (mode == "sing-box-current-owned-service-runtime")
    exit(sing_box_current_owned_service_runtime() ? 0 : 1);
else if (mode == "sing-box-deleted-owned-service-runtime")
    exit(sing_box_deleted_owned_service_runtime() ? 0 : 1);
else if (mode == "sing-box-process-conflict")
    exit(sing_box_process_conflict(SING_BOX_CONFLICT_RECHECKS) ? 0 : 1);
else if (mode == "sing-box-one-shot-argv-fixture")
    exit(sing_box_one_shot_argv(json(ARGV[1])) ? 0 : 1);
else if (mode == "sing-box-exe-path-fixture")
    exit(sing_box_exe_path(ARGV[1]) ? 0 : 1);
else if (mode == "sing-box-exe-kind-fixture")
    print(sing_box_exe_kind(ARGV[1]), "\n");
else if (mode == "stopped-owned-pid-observation-fixture")
    print(stopped_owned_pid_observation(ARGV[1], ARGV[2] == "gone" ? null : ARGV[2],
        arg_bool(ARGV[3]), ARGV[4], ARGV[5]), "\n");
else if (mode == "verified-sing-box-runtime-fixture") {
    let verified = verified_sing_box_runtime(ARGV[1], ARGV[2] == "gone" ? null : ARGV[2],
        arg_bool(ARGV[3]), ARGV[4], ARGV[5], ARGV[6] == "gone" ? null : ARGV[6], arg_bool(ARGV[7]));
    if (verified == null)
        exit(1);
    print(verified.pid, ":", verified.start_ticks, "\n");
}
else if (mode == "write-managed-upgrade-sing-box-marker")
    exit(write_managed_upgrade_sing_box_marker(ARGV[1]) ? 0 : 1);
else if (mode == "wait-managed-upgrade-sing-box-exit")
    exit(wait_managed_upgrade_sing_box_exit(ARGV[1], ARGV[2], ARGV[3]) ? 0 : 1);
else if (mode == "sing-box-service-stable")
    exit(sing_box_service_stable(ARGV[1]) ? 0 : 1);
else if (mode == "process-age-seconds-fixture") {
    let age = process_age_seconds_from_ticks(ARGV[1], ARGV[2]);
    if (age == null)
        exit(1);
    print(age, "\n");
}
else if (mode == "sing-box-pid-replaced-fixture")
    exit(sing_box_pid_replaced(ARGV[1], ARGV[2], ARGV[3]) ? 0 : 1);
else if (mode == "sing-box-reload-previous-pid-fixture")
    print(sing_box_reload_previous_pid(ARGV[1], ARGV[2], ARGV[3]), "\n");
else if (mode == "sing-box-runtime-reload-needed-fixture")
    exit(sing_box_runtime_reload_needed(ARGV[1], ARGV[2], ARGV[3]) ? 0 : 1);
else if (mode == "prokop-running")
    exit(prokop_running(ARGV[1], ARGV[2], ARGV[3]) ? 0 : 1);
else if (mode == "prokop-stably-running")
    exit(prokop_stably_running(ARGV[1], ARGV[2], ARGV[3], ARGV[4]) ? 0 : 1);
else if (mode == "wait-prokop-stable-start")
    exit(wait_prokop_stable_start(ARGV[1], ARGV[2], ARGV[3], ARGV[4], ARGV[5]) ? 0 : 1);
else if (mode == "runtime-apply-allowed")
    exit(runtime_apply_allowed(ARGV[1]) ? 0 : 1);
else if (mode == "stop-requested")
    exit(stop_requested() ? 0 : 1);
else if (mode == "list-has-remote-references" || mode == "list-has-remote-sing-box-rulesets")
    exit(list_has_remote_references(ARGV[1]) ? 0 : 1);
else if (mode == "community-service-has-subnet-list")
    exit(community_service_has_subnet_list(ARGV[1]) ? 0 : 1);
else if (mode == "filter-community-subnet-lists")
    filter_community_subnet_lists(ARGV[1]);
else if (mode == "rule-has-list-update-source")
    exit(rule_has_list_update_source(ARGV[1], ARGV[2], ARGV[3], ARGV[4], ARGV[5], ARGV[6], ARGV[7]) ? 0 : 1);
else if (mode == "rule-has-nft-list-update-source")
    exit(rule_has_nft_list_update_source(ARGV[1], ARGV[2], ARGV[3], ARGV[4], ARGV[5], ARGV[6]) ? 0 : 1);
else if (mode == "rule-has-subscription-update-source")
    exit(rule_has_subscription_update_source(ARGV[1], ARGV[2]) ? 0 : 1);
else if (mode == "service-trigger-signature")
    exit(print_signature_hash(service_trigger_signature_body(uci_settings())) ? 0 : 1);
else if (mode == "service-trigger-signature-fixture") {
    let data = fixture_data(ARGV[1]);
    exit(print_signature_hash(service_trigger_signature_body(fixture_settings(data))) ? 0 : 1);
}
else if (mode == "dnsmasq-signature")
    exit(print_signature_hash(dnsmasq_signature_body(uci_settings(), uci_dnsmasq(), uci_exists("dhcp.prokop"), uci_sections("section"))) ? 0 : 1);
else if (mode == "dnsmasq-signature-fixture") {
    let data = fixture_data(ARGV[1]);
    exit(print_signature_hash(dnsmasq_signature_body(fixture_settings(data), fixture_dnsmasq(data), fixture_legacy_dnsmasq_present(data), fixture_section_list(data))) ? 0 : 1);
}
else if (mode == "sing-box-signature")
    exit(print_signature_hash(sing_box_signature_body(uci_settings(), uci_sections("section"), mwan3_active())) ? 0 : 1);
else if (mode == "sing-box-signature-fixture") {
    let data = fixture_data(ARGV[1]);
    exit(print_signature_hash(sing_box_signature_body(fixture_settings(data), fixture_section_list(data), fixture_mwan3_active(data))) ? 0 : 1);
}
else if (mode == "sing-box-signature-body-fixture") {
    let data = fixture_data(ARGV[1]);
    print(sing_box_signature_body(fixture_settings(data), fixture_section_list(data), fixture_mwan3_active(data)));
}
else if (mode == "nft-signature")
    exit(print_signature_hash(nft_runtime_signature_body(uci_settings(), uci_sections("section"))) ? 0 : 1);
else if (mode == "nft-signature-fixture") {
    let data = fixture_data(ARGV[1]);
    exit(print_signature_hash(nft_runtime_signature_body(fixture_settings(data), fixture_section_list(data))) ? 0 : 1);
}
else if (mode == "zapret-queue-signature")
    exit(print_signature_hash(action_queue_signature_body(uci_sections("section"), "zapret", "zapret_queue.section")) ? 0 : 1);
else if (mode == "zapret-queue-signature-fixture") {
    let data = fixture_data(ARGV[1]);
    exit(print_signature_hash(action_queue_signature_body(fixture_section_list(data), "zapret", "zapret_queue.section")) ? 0 : 1);
}
else if (mode == "zapret-runtime-signature")
    exit(print_signature_hash(zapret_runtime_signature_body(uci_sections("section"))) ? 0 : 1);
else if (mode == "zapret-runtime-signature-fixture") {
    let data = fixture_data(ARGV[1]);
    exit(print_signature_hash(zapret_runtime_signature_body(fixture_section_list(data))) ? 0 : 1);
}
else if (mode == "zapret2-queue-signature")
    exit(print_signature_hash(action_queue_signature_body(uci_sections("section"), "zapret2", "zapret2_queue.section")) ? 0 : 1);
else if (mode == "zapret2-queue-signature-fixture") {
    let data = fixture_data(ARGV[1]);
    exit(print_signature_hash(action_queue_signature_body(fixture_section_list(data), "zapret2", "zapret2_queue.section")) ? 0 : 1);
}
else if (mode == "zapret2-runtime-signature")
    exit(print_signature_hash(zapret2_runtime_signature_body(uci_sections("section"))) ? 0 : 1);
else if (mode == "zapret2-runtime-signature-fixture") {
    let data = fixture_data(ARGV[1]);
    exit(print_signature_hash(zapret2_runtime_signature_body(fixture_section_list(data))) ? 0 : 1);
}
else if (mode == "byedpi-runtime-signature")
    exit(print_signature_hash(byedpi_runtime_signature_body(uci_sections("section"))) ? 0 : 1);
else if (mode == "byedpi-runtime-signature-fixture") {
    let data = fixture_data(ARGV[1]);
    exit(print_signature_hash(byedpi_runtime_signature_body(fixture_section_list(data))) ? 0 : 1);
}
else if (mode == "dont-touch-dhcp")
    print(dont_touch_dhcp_value(uci_settings()), "\n");
else if (mode == "dont-touch-dhcp-fixture") {
    let data = fixture_data(ARGV[1]);
    print(dont_touch_dhcp_value(fixture_settings(data)), "\n");
}
else if (mode == "settings-update-interval")
    print(settings_update_interval(uci_settings()), "\n");
else if (mode == "settings-update-interval-fixture") {
    let data = fixture_data(ARGV[1]);
    print(settings_update_interval(fixture_settings(data)), "\n");
}
else if (mode == "remote-ruleset-update-interval") {
    let update_interval = settings_update_interval(uci_settings());
    print(update_interval != "" ? update_interval : as_string(ARGV[1]), "\n");
}
else if (mode == "subscription-update-interval")
    print(section_subscription_update_interval(uci_section(ARGV[1])), "\n");
else if (mode == "subscription-update-interval-fixture") {
    let data = fixture_data(ARGV[1]);
    let sections = fixture_section_list(data);
    let name = as_string(ARGV[2]);
    for (let section in sections) {
        section = object_or_empty(section);
        if (section_name(section) == name) {
            print(section_subscription_update_interval(section), "\n");
            exit(0);
        }
    }
    print("\n");
}
else if (mode == "urltest-check-interval")
    print(section_urltest_check_interval(uci_section(ARGV[1])), "\n");
else if (mode == "urltest-check-interval-fixture") {
    let data = fixture_data(ARGV[1]);
    let sections = fixture_section_list(data);
    let name = as_string(ARGV[2]);
    for (let section in sections) {
        section = object_or_empty(section);
        if (section_name(section) == name) {
            print(section_urltest_check_interval(section), "\n");
            exit(0);
        }
    }
    print("\n");
}
else if (mode == "list-update-signature")
    exit(print_signature_hash(list_update_signature_body(uci_sections("section"))) ? 0 : 1);
else if (mode == "list-update-signature-fixture") {
    let data = fixture_data(ARGV[1]);
    exit(print_signature_hash(list_update_signature_body(fixture_section_list(data))) ? 0 : 1);
}
else if (mode == "cron-signature")
    exit(print_signature_hash(cron_signature_body(uci_settings(), uci_sections("section"))) ? 0 : 1);
else if (mode == "cron-signature-fixture") {
    let data = fixture_data(ARGV[1]);
    exit(print_signature_hash(cron_signature_body(fixture_settings(data), fixture_section_list(data))) ? 0 : 1);
}
else if (mode == "cron-signature-body-fixture") {
    let data = fixture_data(ARGV[1]);
    print(cron_signature_body(fixture_settings(data), fixture_section_list(data)));
}
else if (mode == "urltest-enabled-sections")
    print_urltest_enabled_sections(uci_sections("section"));
else if (mode == "urltest-enabled-sections-fixture") {
    let data = fixture_data(ARGV[1]);
    print_urltest_enabled_sections(fixture_section_list(data));
}
else if (mode == "has-remote-sing-box-ruleset-sources")
    exit(has_remote_sing_box_ruleset_sources_from_sections(uci_sections("section")) ? 0 : 1);
else if (mode == "has-remote-sing-box-ruleset-sources-fixture")
    exit(has_remote_sing_box_ruleset_sources_from_sections(fixture_sections(ARGV[1])) ? 0 : 1);
else if (mode == "has-list-update-sources")
    exit(has_list_update_sources_from_sections(uci_sections("section")) ? 0 : 1);
else if (mode == "has-list-update-sources-fixture")
    exit(has_list_update_sources_from_sections(fixture_sections(ARGV[1])) ? 0 : 1);
else if (mode == "has-subscription-update-sources")
    exit(has_subscription_update_sources_from_sections(uci_sections("section")) ? 0 : 1);
else if (mode == "has-subscription-update-sources-fixture")
    exit(has_subscription_update_sources_from_sections(fixture_sections(ARGV[1])) ? 0 : 1);
else if (mode == "has-nft-list-update-sources")
    exit(has_nft_list_update_sources_from_sections(uci_sections("section")) ? 0 : 1);
else if (mode == "has-nft-list-update-sources-fixture")
    exit(has_nft_list_update_sources_from_sections(fixture_sections(ARGV[1])) ? 0 : 1);
else {
    warn("Usage: service/state.uc <operation> ...\n");
    exit(1);
}
