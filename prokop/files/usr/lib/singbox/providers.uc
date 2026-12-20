#!/usr/bin/env ucode

// Subscription updates without a sing-box restart (issue #11), opt-in:
// settings.subscription_hot_update, off by default.
//
// A restart of sing-box drops every proxied connection, also those through
// servers an update did not touch (a long video stream through another
// server of the rule). sing-box-extended 2.7.3 and newer read outbounds from
// a "local" provider: a file of outbounds that the running core watches and
// reloads in place (provider/local/provider.go). On a change it creates only
// the outbounds whose options changed, removes the ones that are gone, keeps
// every other outbound object as it is, and refreshes the groups that list
// the provider (protocol/group/selector.go, urltest.go onProviderUpdated).
// Connections through a server that was removed or changed may end; the
// others go on.
//
// config.json stays what it always was: the complete configuration, with
// every server outbound in it, checked by `sing-box check`, backed up and
// restored by every transaction, and read by every other part of Prokop
// (Priority, the dashboard, diagnostics). With the option on, sing-box runs
// a configuration derived from it (RUNTIME_CONFIG, its conffile): the same
// configuration, in which the server outbounds of each subscription rule
// sit in a provider file (PROVIDER_DIR/<rule>.json) and the groups list
// that provider. The derivation is done before each start of sing-box
// (start-managed-sing-box-runtime), so a rollback that restores config.json
// and restarts sing-box restores the providers too.
//
// The derived configuration must mean the same as config.json, or sing-box
// runs config.json as it is (a plain copy): every reason not to derive is
// logged, and the next start decides again.
// - A server of rule R is the outbound "R/<name>" (the generator names them
//   so with the option on); it becomes "<name>" in provider R, which the
//   core calls "R/<name>" again: every tag stays as it was.
// - Groups (selector, urltest) list a provider and an include regex of
//   exactly their servers; one that lists every server of the provider
//   lists the provider without a regex, and a server that a later update
//   adds joins it then, as it would join it in config.json.
// - The core puts a group's own outbounds before the provider's. A
//   selector's default that is a server must then still be its first
//   member; a urltest's members keep their order or nothing is derived.
// - Nothing but a group may name a server (a route rule, a detour, another
//   server), and a server must not be a group or a direct/block/dns
//   outbound (the core's provider parser skips those).
//
// A subscription update (components/updates.uc) applies a new list
// without a restart when the derived configuration of the update equals
// the running one byte for byte and only provider files differ: it
// writes those (a rename into place, which the core watches), then asks
// the Clash API until each provider lists the new servers. A provider that
// does not take its new file within VERIFY_SECONDS gets its previous file
// back, and the update restarts sing-box the usual way. Everything else
// (a new rule, a group whose members a filter picks, a core without
// providers) restarts sing-box as before.
//
// NOT TESTED on a router, nor against a running sing-box-extended: the
// tests run with a stub Clash API. The core's behaviour is read from its
// source (shtorm-7/sing-box-extended v1.14.6-extended-2.7.4).

let fs = require("fs");
if ((sourcepath(1) == null || sourcepath(1) == "") && ARGV[0] != null)
    require("core.common").rust_dispatch("singbox/providers", sourcepath(), ARGV);
let common = require("core.common");
let durable = require("core.durable");
let uci_core = require("core.uci");

const CONFIG_NAME = getenv("PROKOP_CONFIG_NAME") || "prokop";
const LIB_DIR = getenv("PROKOP_LIB") || "/usr/lib/prokop";
const RUNTIME_STATE_DIR = getenv("PROKOP_RUNTIME_STATE_DIR") || "/var/run/prokop";
const RUNTIME_CONFIG = getenv("PROKOP_SING_BOX_RUNTIME_CONFIG") || RUNTIME_STATE_DIR + "/sing-box-runtime.json";
const PROVIDER_DIR = getenv("PROKOP_SING_BOX_PROVIDER_DIR") || RUNTIME_STATE_DIR + "/sing-box-providers";
const DEFAULT_SING_BOX_CONFIG_PATH = "/etc/sing-box/config.json";
const VERIFY_SECONDS = int(getenv("PROKOP_PROVIDER_VERIFY_SECONDS") || "5");
// The first sing-box-extended whose providers swap their outbounds under a
// lock and update the groups after it (cb165a381, 2.7.3).
const MIN_EXTENDED = [ 2, 7, 3 ];
const GROUP_TYPES = [ "selector", "urltest" ];
// What the core's provider parser leaves out (parser/singbox/parser.go).
const NOT_PROVIDED_TYPES = [ "selector", "urltest", "direct", "block", "dns" ];
const RULE_NAME = /^[A-Za-z0-9_]+$/;

function as_string(value) {
    return value == null ? "" : "" + value;
}

function array_or_empty(value) {
    return type(value) == "array" ? value : [];
}

function object_or_empty(value) {
    return type(value) == "object" ? value : {};
}

function log_message(message, level) {
    system("logger -t prokop " + common.shell_quote("[" + as_string(level || "info") + "] " + as_string(message)) + " >/dev/null 2>&1");
}

function bool_text(value) {
    return index([ "1", "true", "yes", "on", "enabled" ], lc(trim(as_string(value)))) >= 0;
}

// The option is on.
function requested(settings) {
    if (settings == null)
        settings = uci_core.get_all(CONFIG_NAME, "settings");
    return bool_text(object_or_empty(settings).subscription_hot_update);
}

// [ major, minor, patch ] of sing-box-extended in a version string
// ("1.14.6-extended-2.7.4"), or null.
function extended_version(version) {
    let parts = match(as_string(version), /-extended-([0-9]+)\.([0-9]+)\.([0-9]+)/);
    return parts != null ? [ int(parts[1]), int(parts[2]), int(parts[3]) ] : null;
}

// The core reloads provider files in place.
function core_supports(version) {
    let v = extended_version(version);
    if (v == null)
        return false;
    for (let i = 0; i < 3; i++)
        if (v[i] != MIN_EXTENDED[i])
            return v[i] > MIN_EXTENDED[i];
    return true;
}

// The generator names the servers of subscription rules for providers.
function active(settings, version) {
    return requested(settings) && core_supports(version);
}

// The tag of a server of rule section_name, from the name it would have had.
function node_tag(section_name, base) {
    return as_string(section_name) + "/" + as_string(base);
}

// The configuration file sing-box is started with.
function conffile(settings, config_path) {
    return requested(settings) ? RUNTIME_CONFIG : as_string(config_path);
}

function provider_path(tag) {
    return PROVIDER_DIR + "/" + tag + ".json";
}

// A Go RE2 literal of value (regexp.QuoteMeta).
function quote_meta(value) {
    value = as_string(value);
    let out = "";
    for (let i = 0; i < length(value); i++) {
        let c = substr(value, i, 1);
        if (index("\\.+*?()|[]{}^$", c) >= 0)
            out += "\\";
        out += c;
    }
    return out;
}

function deep_copy(value) {
    return json(sprintf("%J", value));
}

// Whether a string anywhere in value is a key of names, skipping the
// object keys in skip at the top level of each object.
function names_any(value, names, skip) {
    if (type(value) == "string")
        return names[value] != null;
    if (type(value) == "array") {
        for (let item in value)
            if (names_any(item, names, null))
                return true;
        return false;
    }
    if (type(value) == "object") {
        for (let key, item in value)
            if (!(skip != null && skip[key]) && names_any(item, names, null))
                return true;
    }
    return false;
}

function failure(reason) {
    return { converted: false, reason };
}

// The configuration with the servers of the rules in rule_names moved into
// providers: { converted: true, config, providers: { <rule>: [outbound] } }
// with each server's tag as the provider names it, or { converted: false,
// reason } when the result would not mean the same (see the top).
function convert(config, rule_names) {
    if (type(config) != "object" || type(config.outbounds) != "array")
        return failure("the configuration has no outbounds");
    if (config.providers != null)
        return failure("the configuration has providers of its own");
    let wanted = {};
    for (let name in array_or_empty(rule_names))
        if (match(as_string(name), RULE_NAME) != null)
            wanted[name] = true;

    // The servers: rule -> tags in order; tag -> rule.
    let owner = {};
    let order = {};
    let rules = [];
    let kept = [];
    let nodes = {};
    for (let outbound in config.outbounds) {
        let tag = as_string(object_or_empty(outbound).tag);
        let slash = index(tag, "/");
        let rule = slash > 0 ? substr(tag, 0, slash) : "";
        if (rule == "" || !wanted[rule] || index(GROUP_TYPES, as_string(outbound.type)) >= 0) {
            push(kept, outbound);
            continue;
        }
        if (index(NOT_PROVIDED_TYPES, as_string(outbound.type)) >= 0)
            return failure("outbound '" + tag + "' is of a type a provider cannot hold");
        if (substr(tag, slash + 1) == "")
            return failure("outbound '" + tag + "' has no name within its rule");
        if (order[rule] == null) {
            order[rule] = [];
            push(rules, rule);
        }
        push(order[rule], tag);
        owner[tag] = rule;
        nodes[tag] = outbound;
    }
    if (length(rules) == 0)
        return failure("no subscription servers");

    let result = deep_copy(config);
    result.outbounds = [];
    for (let outbound in kept) {
        outbound = deep_copy(outbound);
        let members = array_or_empty(outbound.outbounds);
        let provided = filter(members, tag => owner[tag] != null);
        if (length(provided) == 0) {
            push(result.outbounds, outbound);
            continue;
        }
        let group_type = as_string(outbound.type);
        let tag = as_string(outbound.tag);
        if (index(GROUP_TYPES, group_type) < 0)
            return failure("outbound '" + tag + "' lists servers and is no selector or urltest");
        if (outbound.providers != null || outbound.include != null || outbound.exclude != null ||
            outbound.use_all_providers != null)
            return failure("group '" + tag + "' already selects by provider");

        let own = filter(members, member => owner[member] == null);
        let group_rules = [];
        let picked = {};
        for (let member in provided) {
            if (picked[owner[member]] == null) {
                picked[owner[member]] = {};
                push(group_rules, owner[member]);
            }
            picked[owner[member]][member] = true;
        }
        // The members as the core will list them.
        let core_order = [ ...own ];
        let alternatives = [];
        for (let rule in group_rules) {
            let all = true;
            for (let member in order[rule]) {
                if (picked[rule][member])
                    push(core_order, member);
                else
                    all = false;
            }
            if (all)
                push(alternatives, quote_meta(rule) + "/.*");
            else
                for (let member in order[rule])
                    if (picked[rule][member])
                        push(alternatives, quote_meta(member));
        }
        if (group_type == "urltest" && join("\n", core_order) != join("\n", members))
            return failure("urltest group '" + tag + "' lists its servers in an order of its own");

        if (outbound.default != null && owner[as_string(outbound.default)] != null) {
            if (length(own) > 0 || core_order[0] != outbound.default)
                return failure("selector '" + tag + "' defaults to a server that would not come first");
            // The core resolves a default before the provider has loaded:
            // the first member is the default without it.
            delete outbound.default;
        }

        outbound.outbounds = own;
        outbound.providers = group_rules;
        let every = length(alternatives) == length(group_rules);
        for (let i = 0; every && i < length(group_rules); i++)
            if (alternatives[i] != quote_meta(group_rules[i]) + "/.*")
                every = false;
        if (!every)
            outbound.include = "^(?:" + join("|", alternatives) + ")$";
        push(result.outbounds, outbound);
    }

    // Nothing but a group membership may name a server.
    let skip = { outbounds: true, providers: true, include: true };
    for (let outbound in result.outbounds)
        if (names_any(outbound, owner, index(GROUP_TYPES, as_string(outbound.type)) >= 0 ? skip : null))
            return failure("outbound '" + as_string(outbound.tag) + "' names a subscription server");
    for (let key, value in result)
        if (key != "outbounds" && names_any(value, owner, null))
            return failure("'" + key + "' names a subscription server");

    let providers = {};
    for (let rule in rules) {
        providers[rule] = [];
        for (let tag in order[rule]) {
            let server = deep_copy(nodes[tag]);
            server.tag = substr(tag, length(rule) + 1);
            if (names_any(server, owner, { tag: true }))
                return failure("server '" + tag + "' names another subscription server");
            push(providers[rule], server);
        }
    }
    result.providers = map(rules, rule => ({ type: "local", tag: rule, path: provider_path(rule) }));
    return { converted: true, config: result, providers };
}

function json_text(value) {
    return sprintf("%J\n", value);
}

// The rules whose servers go into providers: the rule sections, by the
// prefix of the servers' tags.
function rule_names(config) {
    let names = [];
    for (let outbound in array_or_empty(object_or_empty(config).outbounds)) {
        let tag = as_string(object_or_empty(outbound).tag);
        let slash = index(tag, "/");
        if (slash <= 0)
            continue;
        let rule = substr(tag, 0, slash);
        if (index(names, rule) < 0 && match(rule, RULE_NAME) != null &&
            as_string(object_or_empty(uci_core.get_all(CONFIG_NAME, rule))[".type"]) == "section")
            push(names, rule);
    }
    return names;
}

function command_text(command) {
    let out = fs.popen(command);
    if (out == null)
        return "";
    let text = out.read("all");
    out.close();
    return as_string(text);
}

function sing_box_version() {
    return trim(command_text("ucode -L " + common.shell_quote(LIB_DIR) + " " +
        common.shell_quote(LIB_DIR + "/singbox/runtime.uc") + " version 2>/dev/null"));
}

// What sing-box runs for the configuration at config_path:
// { runtime: text, providers: { rule: text }, converted, reason }.
function derive(config_path, version) {
    let text = fs.readfile(config_path);
    if (text == null)
        return null;
    if (!core_supports(version))
        return { runtime: text, providers: {}, converted: false,
            reason: "sing-box-extended " + join(".", MIN_EXTENDED) + " or newer is required" };
    let config = null;
    try {
        config = json(text);
    }
    catch (e) {
        return { runtime: text, providers: {}, converted: false, reason: "the configuration is no JSON" };
    }
    let result = convert(config, rule_names(config));
    if (!result.converted)
        return { runtime: text, providers: {}, converted: false, reason: result.reason };
    let providers = {};
    for (let rule, outbounds in result.providers)
        providers[rule] = json_text({ outbounds });
    return { runtime: json_text(result.config), providers, converted: true, reason: "" };
}

// The core watches the directory (sagernet/fswatch): a sing-box without
// root must be able to read it. The names in it are rule names.
function ensure_provider_dir() {
    if (fs.stat(PROVIDER_DIR) == null)
        system("mkdir -p " + common.shell_quote(PROVIDER_DIR) + " >/dev/null 2>&1");
    return fs.stat(PROVIDER_DIR)?.type == "directory" && fs.chmod(PROVIDER_DIR, 0755);
}

// A provider file, renamed into place: the core sees the new file whole.
// The new file gets the owner and mode of the one it replaces before the
// rename, so that a sing-box without root (singbox/unprivileged.uc) can
// read it as soon as it sees it.
function write_provider(rule, text) {
    let path = provider_path(rule);
    let tmp = durable.temp_path(path);
    let previous = fs.stat(path);
    fs.unlink(tmp);
    let out = fs.open(tmp, "w", 0600);
    let written = out != null && out.write(text) != null;
    if (out != null)
        out.close();
    if (!written || fs.readfile(tmp) !== text ||
        (previous != null && (!fs.chown(tmp, previous.uid, previous.gid) || !fs.chmod(tmp, previous.mode & 07777))) ||
        !fs.rename(tmp, path)) {
        fs.unlink(tmp);
        return false;
    }
    return true;
}

function check(path) {
    let log = RUNTIME_STATE_DIR + "/sing-box-runtime.check." + as_string(fs.readlink("/proc/self"));
    let status = system(common.shell_command(common.sing_box_check_args(path)) + " >" + common.shell_quote(log) + " 2>&1");
    let reason = trim(as_string(fs.readfile(log)));
    fs.unlink(log);
    return { ok: status == 0, reason: reason != "" ? reason : "exit status " + status };
}

// Before each start of sing-box: RUNTIME_CONFIG and its provider files
// from config.json. Without the option, nothing.
function prepare_runtime(config_path, version) {
    let settings = uci_core.get_all(CONFIG_NAME, "settings");
    if (!requested(settings))
        return true;
    config_path = as_string(config_path);
    if (config_path == "")
        config_path = as_string(object_or_empty(settings).config_path) || DEFAULT_SING_BOX_CONFIG_PATH;
    if (version == null)
        version = sing_box_version();
    let derived = derive(config_path, version);
    if (derived == null) {
        log_message("Cannot read " + config_path + " to derive the sing-box runtime configuration", "error");
        return false;
    }
    if (!ensure_provider_dir()) {
        log_message("Cannot create " + PROVIDER_DIR + "; subscription servers stay in the sing-box configuration", "warn");
        derived = { runtime: fs.readfile(config_path), providers: {}, converted: false, reason: "no provider directory" };
    }
    for (let rule, text in derived.providers)
        if (fs.readfile(provider_path(rule)) !== text && !write_provider(rule, text)) {
            log_message("Cannot write the provider file of rule '" + rule + "'; subscription servers stay in the sing-box configuration", "warn");
            derived = { runtime: fs.readfile(config_path), providers: {}, converted: false, reason: "provider file" };
            break;
        }
    if (derived.converted) {
        let candidate = RUNTIME_CONFIG + ".candidate";
        let checked = durable.checked_replace(durable.temp_path(candidate), candidate, derived.runtime, 0600) ? check(candidate) : { ok: false, reason: "cannot write " + candidate };
        fs.unlink(candidate);
        if (!checked.ok) {
            log_message("sing-box refused the configuration with subscription providers (" + checked.reason + "); it runs " + config_path + " as it is", "warn");
            derived = { runtime: fs.readfile(config_path), providers: {}, converted: false, reason: "check" };
        }
    }
    // Provider files of rules that are gone.
    for (let path in (fs.glob(PROVIDER_DIR + "/*.json") || [])) {
        let rule = replace(fs.basename(path), /\.json$/, "");
        if (derived.providers[rule] == null)
            fs.unlink(path);
    }
    if (fs.readfile(RUNTIME_CONFIG) !== derived.runtime &&
        !durable.checked_replace(durable.temp_path(RUNTIME_CONFIG), RUNTIME_CONFIG, derived.runtime, 0600)) {
        log_message("Cannot write " + RUNTIME_CONFIG + "; sing-box was not started", "error");
        return false;
    }
    if (derived.converted)
        log_message("sing-box reads the servers of rule(s) " + join(", ", sort(keys(derived.providers))) +
            " from providers: their subscription updates apply without a restart", "info");
    else
        log_message("Subscription updates restart sing-box: " + derived.reason, "info");
    try {
        require("singbox.unprivileged").prepare(RUNTIME_CONFIG);
    }
    catch (e) {
        log_message("Cannot decide the sing-box user: " + e.message + "; sing-box runs as root", "error");
    }
    return true;
}

// The provider as the running core lists it, or null.
function provider_state(rule) {
    let text = command_text("ucode -L " + common.shell_quote(LIB_DIR) + " " +
        common.shell_quote(LIB_DIR + "/diagnostics/runtime.uc") + " clash-api get_provider " +
        common.shell_quote(rule) + " 2>/dev/null");
    try {
        let value = json(as_string(text));
        return type(value) == "object" && type(value.proxies) == "array" ? value : null;
    }
    catch (e) {
        return null;
    }
}

function provider_names(state) {
    return map(array_or_empty(object_or_empty(state).proxies), proxy => as_string(object_or_empty(proxy).name));
}

// The servers the provider file text lists, as the core names them.
function expected_names(rule, text) {
    return map(array_or_empty(object_or_empty(json(text)).outbounds), server => rule + "/" + as_string(server.tag));
}

// Applies the configuration at stage_path to the running sing-box without
// a restart. Exit status: 0 applied (the caller commits the stage), 3 not
// applicable or not taken (nothing changed; the caller restarts sing-box),
// 1 the previous provider files could not be put back.
function hot_apply(stage_path, version) {
    let settings = uci_core.get_all(CONFIG_NAME, "settings");
    if (!requested(settings))
        return 3;
    let config_path = as_string(object_or_empty(settings).config_path) || DEFAULT_SING_BOX_CONFIG_PATH;
    let conffile_now = as_string(uci_core.get("sing-box.main.conffile"));
    if (conffile_now != RUNTIME_CONFIG) {
        log_message("sing-box does not run the derived configuration yet; the subscription update restarts it", "info");
        return 3;
    }
    if (version == null)
        version = sing_box_version();
    let derived = derive(stage_path, version);
    if (derived == null || !derived.converted) {
        log_message("The subscription update restarts sing-box: " + (derived == null ? "the new configuration cannot be read" : derived.reason), "info");
        return 3;
    }
    let live = fs.readfile(RUNTIME_CONFIG);
    if (live !== derived.runtime) {
        log_message("The subscription update changes more than the servers of a provider; it restarts sing-box", "info");
        return 3;
    }
    let changed = [];
    let previous = {};
    for (let rule, text in derived.providers) {
        let current = fs.readfile(provider_path(rule));
        if (current == null) {
            log_message("The provider file of rule '" + rule + "' is missing; the subscription update restarts sing-box", "warn");
            return 3;
        }
        if (current !== text) {
            push(changed, rule);
            previous[rule] = current;
        }
    }
    let before = {};
    for (let rule in changed) {
        let state = provider_state(rule);
        if (state == null) {
            log_message("The Clash API does not list provider '" + rule + "'; the subscription update restarts sing-box", "info");
            return 3;
        }
        before[rule] = sprintf("%J", state.updatedAt);
    }

    let written = [];
    let ok = true;
    for (let rule in changed) {
        if (!write_provider(rule, derived.providers[rule])) {
            ok = false;
            break;
        }
        push(written, rule);
    }
    let pending = ok ? [ ...changed ] : [];
    for (let waited = 0; ok && length(pending) > 0; waited++) {
        system("sleep 1");
        pending = filter(pending, function(rule) {
            let state = provider_state(rule);
            return state == null || sprintf("%J", state.updatedAt) == before[rule] ||
                join("\n", provider_names(state)) != join("\n", expected_names(rule, derived.providers[rule]));
        });
        if (length(pending) > 0 && waited + 1 >= VERIFY_SECONDS)
            ok = false;
    }
    if (ok) {
        log_message("Subscription servers of rule(s) " + join(", ", changed) + " were updated in the running sing-box without a restart", "info");
        return 0;
    }

    log_message("sing-box did not take the new provider file(s) " + join(", ", length(pending) > 0 ? pending : changed) +
        "; putting the previous ones back and restarting sing-box", "warn");
    let restored = true;
    for (let rule in written)
        if (!write_provider(rule, previous[rule]))
            restored = false;
    return restored ? 3 : 1;
}

function print_line(value) {
    print(as_string(value), "\n");
}

function module_exports() {
    return {
        RUNTIME_CONFIG,
        PROVIDER_DIR,
        MIN_EXTENDED,
        requested,
        core_supports,
        active,
        node_tag,
        conffile,
        quote_meta,
        convert,
        derive,
        prepare_runtime,
        hot_apply
    };
}

if ((sourcepath(1) != null && sourcepath(1) != "") || ARGV[0] == null)
    return module_exports();

let mode = ARGV[0] || "";
if (mode == "prepare-runtime")
    exit(prepare_runtime(ARGV[1] || "", ARGV[2]) ? 0 : 1);
else if (mode == "hot-apply")
    exit(hot_apply(ARGV[1] || "", ARGV[2]));
else if (mode == "conffile")
    print_line(conffile(null, ARGV[1] || ""));
else if (mode == "requested")
    exit(requested(null) ? 0 : 1);
else if (mode == "convert-fixture")
    print(sprintf("%J\n", convert(common.read_json_file(ARGV[1]), split(as_string(ARGV[2]), ","))));
else {
    warn("unknown mode: ", mode, "\n");
    exit(2);
}
