#!/usr/bin/env ucode

let fs = require("fs");
let common = require("core.common");
let rust_result = common.rust_result;
let ip = require("core.ip");
let domain_config = require("config.domain");

function as_string(value) {
    return value == null ? "" : "" + value;
}

function json_decode_text(text) {
    try {
        return json(as_string(text));
    }
    catch (e) {
        return null;
    }
}

function read_json_file(path) {
    let data = fs.readfile(path);
    return data == null ? null : json_decode_text(data);
}

// On a full tmpfs writefile reports success and the file stays short or
// empty (stdio writes on close and that error is lost): a regular file
// must hold all of text (UC-223).
function write_text_file(path, text) {
    text = as_string(text);
    let result = fs.writefile(path, text);
    if (result == null)
        return false;
    if (type(result) == "boolean" && !result)
        return false;
    let stat = fs.stat(path);
    return stat != null && (stat.type != "file" || stat.size == length(text));
}

function write_json_file(path, value) {
    return write_text_file(path, sprintf("%J", value) + "\n");
}

function array_or_empty(value) {
    return type(value) == "array" ? value : [];
}

function array_from_value(value) {
    if (value == null)
        return [];
    if (type(value) == "array")
        return value;
    return [ value ];
}

function object_or_empty(value) {
    return type(value) == "object" ? value : {};
}

function trim_string(value) {
    let text = as_string(value);
    let start_match = match(text, /^[ \t\r\n]*/);
    let start = start_match ? length(start_match[0]) : 0;
    let end = length(text);

    while (end > start && match(substr(text, end - 1, 1), /[ \t\r\n]/))
        end--;

    return substr(text, start, end - start);
}

function sort_values(values) {
    sort(values, function(first, second) {
        first = sprintf("%J", first);
        second = sprintf("%J", second);
        return first == second ? 0 : (first < second ? -1 : 1);
    });
    return values;
}

function unique_values(values) {
    values = sort_values(values);
    let result = [];
    let previous = null;
    let has_previous = false;

    for (let value in values) {
        let encoded = sprintf("%J", value);
        if (!has_previous || encoded != previous) {
            push(result, value);
            previous = encoded;
            has_previous = true;
        }
    }

    return result;
}

function create_source(path) {
    if (!write_json_file(path, { version: 3, rules: [] }))
        exit(1);
}

function ruleset_tag(section, name, kind) {
    kind = as_string(kind);
    return kind == ""
        ? as_string(section) + "-" + as_string(name) + "-ruleset"
        : as_string(section) + "-" + as_string(name) + "-" + kind + "-ruleset";
}

function legacy_patch_source_values(path, key, values) {
    let ruleset = object_or_empty(read_json_file(path));
    values = array_or_empty(values);

    if (type(ruleset.rules) != "array")
        ruleset.rules = [];

    let found = false;
    for (let rule in ruleset.rules) {
        if (type(rule) == "object" && rule[key] != null) {
            let merged = [];
            for (let item in array_or_empty(rule[key]))
                push(merged, item);
            for (let item in values)
                push(merged, item);
            rule[key] = unique_values(merged);
            found = true;
            break;
        }
    }

    if (!found) {
        let rule = {};
        rule[key] = values;
        push(ruleset.rules, rule);
    }

    if (!write_json_file(path, ruleset))
        exit(1);
}

function valid_patch(result, key) {
    if (result?.key !== key || type(result.source) != "object" || type(result.source.rules) != "array")
        return false;
    for (let rule in result.source.rules)
        if (type(rule) == "object" && type(rule[key]) == "array")
            return true;
    return false;
}

function patch_source_values(path, key, values) {
    let result = rust_result("patch-v1", [ key ], fs.stat(path) ? [ path ] : [],
        () => sprintf("%J", array_or_empty(values)));
    if (result?.kind === "patch" && valid_patch(result, key)) {
        if (!write_json_file(path, result.source))
            exit(1);
        return;
    }
    legacy_patch_source_values(path, key, values);
}

function patch_source(path, key, value_text) {
    patch_source_values(path, key, json_decode_text(value_text));
}

function normalize_plain_ruleset_value(value, kind) {
    if (kind == "domains")
        return domain_config.suffix_to_ascii(value);
    if (kind == "subnets")
        return ip.nft_ip_or_cidr(value) ? value : null;

    return null;
}

function write_optional_lines(path, lines) {
    if (path == null || path == "")
        return;

    if (!write_text_file(path, length(lines) > 0 ? join("\n", lines) + "\n" : ""))
        exit(1);
}

// Rust computes the entire import, including the merge and both reports.
// No output file is opened before the complete reply has been checked.
function rust_import(plain_path, ruleset_path, key, kind, size, report) {
    let paths = [ plain_path ];
    if (fs.stat(ruleset_path))
        push(paths, ruleset_path);
    let result = rust_result("import-v1", [ kind, key, "" + size, report ? "report" : "quiet" ], paths);
    if (result?.kind !== "import" || result.key !== key || type(result.accepted) != "int" ||
        result.accepted < 0 || type(result.counts) != "array" || type(result.invalid) != "array" ||
        (result.accepted > 0 ? !valid_patch(result, key) : result.source != null))
        return null;
    let pending = report ? result.accepted : 0;
    for (let count in result.counts) {
        if (count !== min(pending, size) || count <= 0)
            return null;
        pending -= count;
    }
    for (let invalid in result.invalid)
        if (type(invalid) != "string" || invalid == "")
            return null;
    return pending == 0 ? result : null;
}

function import_plain_list(plain_path, ruleset_path, key, kind, chunk_size_text, invalid_path, counts_path) {
    let chunk_size = int(chunk_size_text || 5000);
    if (chunk_size < 1)
        chunk_size = 5000;

    let result = rust_import(plain_path, ruleset_path, key, kind, chunk_size, invalid_path || counts_path);
    if (result != null) {
        if (result.accepted > 0 && !write_json_file(ruleset_path, result.source))
            exit(1);
        write_optional_lines(invalid_path, result.invalid);
        write_optional_lines(counts_path, result.counts);
        return;
    }

    let data = fs.readfile(plain_path);
    if (data == null)
        exit(1);
    let chunk = [];
    let invalid = [];
    let counts = [];

    for (let line in split(as_string(data), "\n")) {
        line = trim_string(line);

        if (line == "")
            continue;

        let normalized = normalize_plain_ruleset_value(line, kind);
        if (normalized == null) {
            push(invalid, line);
            continue;
        }

        push(chunk, normalized);

        if (length(chunk) == chunk_size) {
            push(counts, "" + length(chunk));
            legacy_patch_source_values(ruleset_path, key, chunk);
            chunk = [];
        }
    }

    if (length(chunk) > 0) {
        push(counts, "" + length(chunk));
        legacy_patch_source_values(ruleset_path, key, chunk);
    }

    write_optional_lines(invalid_path, invalid);
    write_optional_lines(counts_path, counts);
}

function extract_ip_cidr(json_path, output_path) {
    let result = rust_result("extract-v1", [], [ json_path ]);
    if (result?.kind === "extract" && common.complete_lines(result.lines, result.bytes)) {
        if (!write_text_file(output_path, result.lines))
            exit(1);
        return;
    }
    let ruleset = object_or_empty(read_json_file(json_path));
    let lines = [];

    for (let rule in array_or_empty(ruleset.rules)) {
        if (type(rule) != "object")
            continue;
        for (let ip in array_or_empty(rule.ip_cidr))
            push(lines, as_string(ip));
    }

    if (!write_text_file(output_path, length(lines) > 0 ? join("\n", lines) + "\n" : ""))
        exit(1);
}

function parse_port_number(value) {
    let text = trim_string(value);
    if (text == "" || match(text, /[^0-9]/))
        return null;

    let number = int(text);
    if (number < 1 || number > 65535)
        return null;

    return number;
}

function parse_port_interval(value, allow_open) {
    let text = trim_string(value);
    if (text == "")
        return null;

    let separator = index(text, ":") >= 0 ? ":" : (index(text, "-") >= 0 ? "-" : "");
    if (separator == "") {
        let port = parse_port_number(text);
        return port == null ? null : { start: port, end: port };
    }

    let parts = split(text, separator);
    if (length(parts) != 2)
        return null;

    let start = parts[0] == "" && allow_open ? 1 : parse_port_number(parts[0]);
    let end = parts[1] == "" && allow_open ? 65535 : parse_port_number(parts[1]);

    if (start == null || end == null || start > end)
        return null;

    return { start, end };
}

function normalize_port_intervals(intervals) {
    let sorted = [];
    for (let interval in array_or_empty(intervals)) {
        if (type(interval) == "object" && interval.start != null && interval.end != null)
            push(sorted, { start: int(interval.start), end: int(interval.end) });
    }

    sort(sorted, function(first, second) {
        if (first.start == second.start)
            return first.end - second.end;
        return first.start - second.start;
    });

    let result = [];
    for (let interval in sorted) {
        if (length(result) == 0) {
            push(result, interval);
            continue;
        }

        let last = result[length(result) - 1];
        if (interval.start <= last.end + 1) {
            if (interval.end > last.end)
                last.end = interval.end;
        }
        else {
            push(result, interval);
        }
    }

    return result;
}

function direct_port_filter(rule) {
    if (type(rule) != "object")
        return null;

    let intervals = [];
    for (let port in array_from_value(rule.port)) {
        let interval = parse_port_interval(port, false);
        if (interval != null)
            push(intervals, interval);
    }

    for (let port_range in array_from_value(rule.port_range)) {
        let interval = parse_port_interval(port_range, true);
        if (interval != null)
            push(intervals, interval);
    }

    return length(intervals) == 0 ? null : normalize_port_intervals(intervals);
}

function filter_is_empty(filter) {
    return type(filter) == "array" && length(filter) == 0;
}

function intersect_port_filters(first, second) {
    if (first == null)
        return second;
    if (second == null)
        return first;
    if (filter_is_empty(first) || filter_is_empty(second))
        return [];

    let result = [];
    for (let left in first) {
        for (let right in second) {
            let start = left.start > right.start ? left.start : right.start;
            let end = left.end < right.end ? left.end : right.end;
            if (start <= end)
                push(result, { start, end });
        }
    }

    return normalize_port_intervals(result);
}

function union_port_filters(first, second) {
    if (first == null || second == null)
        return null;

    let result = [];
    for (let item in first)
        push(result, item);
    for (let item in second)
        push(result, item);

    return normalize_port_intervals(result);
}

function extract_port_filter(rule) {
    if (type(rule) != "object")
        return null;

    let own_filter = direct_port_filter(rule);
    if (rule.type != "logical" || type(rule.rules) != "array")
        return own_filter;

    let mode = as_string(rule.mode);
    if (mode == "or") {
        let result = null;
        let initialized = false;

        for (let child in rule.rules) {
            let child_filter = extract_port_filter(child);
            if (!initialized) {
                result = child_filter;
                initialized = true;
            }
            else {
                result = union_port_filters(result, child_filter);
            }

            if (result == null)
                break;
        }

        return intersect_port_filters(own_filter, result);
    }

    let result = own_filter;
    for (let child in rule.rules) {
        result = intersect_port_filters(result, extract_port_filter(child));
        if (filter_is_empty(result))
            return result;
    }

    return result;
}

function nft_port_value(interval) {
    return interval.start == interval.end ? "" + interval.start : interval.start + "-" + interval.end;
}

function add_line(lines, value) {
    if (value != "")
        lines[value] = true;
}

function add_ip_cidr_values_to_nft_outputs(rule, port_filter, unscoped_lines, scoped_lines) {
    for (let ip in array_from_value(rule.ip_cidr)) {
        ip = trim_string(ip);
        if (ip == "")
            continue;

        if (port_filter == null) {
            add_line(unscoped_lines, ip);
            continue;
        }

        if (filter_is_empty(port_filter))
            continue;

        for (let interval in port_filter)
            add_line(scoped_lines, ip + " . " + nft_port_value(interval));
    }
}

// nft may decide an address before sing-box only when a rule matches it by
// destination alone, with an optional port constraint: a bypass section
// accepts it there (UC-101). A default rule of destination address matchers
// (alternatives of one another in sing-box) and ports qualifies; invert,
// network, source, process and any other condition do not. An OR descends
// into its children; an AND qualifies when it is one such address rule
// plus port rules. Anything else is left to sing-box, which still applies
// the section's rule.
const NFT_ADDRESS_KEYS = [ "domain", "domain_suffix", "domain_keyword", "domain_regex", "ip_cidr", "ip_is_private" ];

function nft_destination_rule(rule) {
    if (type(rule) != "object")
        return false;
    for (let key, value in rule) {
        if (key == "type" ? value == "default" : key == "invert" ? value === false :
            (index(NFT_ADDRESS_KEYS, key) >= 0 || key == "port" || key == "port_range"))
            continue;
        return false;
    }
    return true;
}

function nft_rule_has_address(rule) {
    for (let key in NFT_ADDRESS_KEYS)
        if (rule[key] != null)
            return true;
    return false;
}

// The rule's own port filter: null without ports, [] (nothing) when its
// port values are all unusable.
function nft_rule_port_filter(rule) {
    let filter = direct_port_filter(rule);
    if (filter == null && (rule.port != null || rule.port_range != null))
        return [];
    return filter;
}

function collect_ip_cidr_nft_outputs(rule, inherited_filter, unscoped_lines, scoped_lines) {
    if (type(rule) != "object")
        return;

    if (rule.type == "logical") {
        for (let key, value in rule)
            if (key != "type" && key != "mode" && key != "rules" && !(key == "invert" && value === false))
                return;
        if (type(rule.rules) != "array")
            return;

        let mode = as_string(rule.mode);
        if (mode == "or") {
            for (let child in rule.rules)
                collect_ip_cidr_nft_outputs(child, inherited_filter, unscoped_lines, scoped_lines);
            return;
        }
        if (mode != "and")
            return;

        let carrier = null;
        let filter = inherited_filter;
        for (let child in rule.rules) {
            if (!nft_destination_rule(child))
                return;
            if (nft_rule_has_address(child)) {
                if (carrier != null)
                    return;
                carrier = child;
            }
            filter = intersect_port_filters(filter, nft_rule_port_filter(child));
            if (filter_is_empty(filter))
                return;
        }
        if (carrier != null)
            add_ip_cidr_values_to_nft_outputs(carrier, filter, unscoped_lines, scoped_lines);
        return;
    }

    if (!nft_destination_rule(rule))
        return;

    let filter = intersect_port_filters(inherited_filter, nft_rule_port_filter(rule));
    if (filter_is_empty(filter))
        return;

    add_ip_cidr_values_to_nft_outputs(rule, filter, unscoped_lines, scoped_lines);
}

// A capture section only sends traffic to sing-box, which then applies the
// section's rule itself, so taking too many addresses is harmless and taking
// too few lets traffic sing-box should route leave directly: every ip_cidr
// of every rule and child is taken, limited by the ports the rule needs.
function collect_ip_cidr_nft_capture_outputs(rule, inherited_filter, unscoped_lines, scoped_lines) {
    if (type(rule) != "object")
        return;

    let own_filter = direct_port_filter(rule);
    let filter = intersect_port_filters(inherited_filter, own_filter);

    if (filter_is_empty(filter))
        return;

    if (rule.type == "logical" && type(rule.rules) == "array") {
        if (as_string(rule.mode) == "and") {
            for (let child in rule.rules) {
                filter = intersect_port_filters(filter, extract_port_filter(child));
                if (filter_is_empty(filter))
                    return;
            }
        }

        add_ip_cidr_values_to_nft_outputs(rule, filter, unscoped_lines, scoped_lines);

        for (let child in rule.rules)
            collect_ip_cidr_nft_capture_outputs(child, filter, unscoped_lines, scoped_lines);

        return;
    }

    add_ip_cidr_values_to_nft_outputs(rule, filter, unscoped_lines, scoped_lines);
}

function write_lines(path, lines_object) {
    let lines = keys(lines_object);
    sort(lines, function(first, second) {
        return first == second ? 0 : (first < second ? -1 : 1);
    });

    return write_text_file(path, length(lines) > 0 ? join("\n", lines) + "\n" : "");
}

// False when an output file could not be written whole: an empty one is
// not a rule set without subnets. A bypass section takes only the addresses
// nft may decide without sing-box; any other section captures every address
// the rule-set may route (UC-101).
function extract_ip_cidr_nft_elements(json_path, unscoped_output_path, scoped_output_path, ports_text, port_ranges_text, bypass) {
    let mode = bypass ? "bypass" : "capture";
    let result = rust_result("nft-v1", [ mode, ports_text || "[]", port_ranges_text || "[]" ], [ json_path ]);
    if (result?.kind === "nft" && result.mode === mode &&
        common.complete_lines(result.unscoped, result.unscoped_bytes) && common.complete_lines(result.scoped, result.scoped_bytes))
        return write_text_file(unscoped_output_path, result.unscoped) && write_text_file(scoped_output_path, result.scoped);

    let ruleset = object_or_empty(read_json_file(json_path));
    let unscoped_lines = {};
    let scoped_lines = {};
    let outer_filter = direct_port_filter({
        port: array_or_empty(json_decode_text(ports_text)),
        port_range: array_or_empty(json_decode_text(port_ranges_text))
    });

    let collect = bypass ? collect_ip_cidr_nft_outputs : collect_ip_cidr_nft_capture_outputs;
    for (let rule in array_or_empty(ruleset.rules))
        collect(rule, outer_filter, unscoped_lines, scoped_lines);

    return write_lines(unscoped_output_path, unscoped_lines) && write_lines(scoped_output_path, scoped_lines);
}

function value_has_domain_matchers(value) {
    if (type(value) == "array") {
        for (let item in value) {
            if (value_has_domain_matchers(item))
                return true;
        }
        return false;
    }

    if (type(value) != "object")
        return false;

    for (let key, item in value) {
        if (key == "domain" || key == "domain_suffix" || key == "domain_keyword" || key == "domain_regex") {
            if (type(item) == "array" && length(item) > 0)
                return true;
            if (type(item) == "string" && item != "")
                return true;
        }

        if (value_has_domain_matchers(item))
            return true;
    }

    return false;
}

function value_has_ip_matchers(value) {
    if (type(value) == "array") {
        for (let item in value)
            if (value_has_ip_matchers(item))
                return true;
        return false;
    }

    if (type(value) != "object")
        return false;

    for (let key, item in value) {
        if (key == "ip_cidr" || key == "source_ip_cidr") {
            if (type(item) == "array" && length(item) > 0)
                return true;
            if (type(item) == "string" && item != "")
                return true;
        }
        if (value_has_ip_matchers(item))
            return true;
    }
    return false;
}

function rust_ruleset_info(path) {
    let result = rust_result("info-v1", [], [ path ]);
    if (result?.kind === "info" && type(result.rules) == "bool" &&
        type(result.domains) == "bool" && type(result.addresses) == "bool")
        return { rules: result.rules, domains: result.domains, addresses: result.addresses };
    return null;
}

function ruleset_info(path) {
    let info = rust_ruleset_info(path);
    if (info)
        return info;
    let data = read_json_file(path);
    return {
        rules: length(array_or_empty(object_or_empty(data).rules)) > 0,
        domains: value_has_domain_matchers(data),
        addresses: value_has_ip_matchers(data)
    };
}

function has_domain_matchers(path) {
    return ruleset_info(path).domains;
}

function has_ip_matchers(path) {
    return ruleset_info(path).addresses;
}

function has_rules(path) {
    let info = rust_ruleset_info(path);
    return info ? info.rules : length(array_or_empty(object_or_empty(read_json_file(path)).rules)) > 0;
}

function module_exports() {
    return {
        create_source,
        patch_source,
        patch_source_values,
        import_plain_list,
        extract_ip_cidr,
        extract_ip_cidr_nft_elements,
        ruleset_info,
        has_domain_matchers,
        has_ip_matchers,
        has_rules,
        ruleset_tag,
        read_json_file,
        write_json_file
    };
}

if (sourcepath(1) != null && sourcepath(1) != "")
    return module_exports();

let mode = ARGV[0] || "";
require("core.common").rust_dispatch("routing/rulesets", sourcepath(), ARGV);

if (mode == "create-source")
    create_source(ARGV[1]);
else if (mode == "tag")
    print(ruleset_tag(ARGV[1], ARGV[2], ARGV[3]), "\n");
else if (mode == "patch-source")
    patch_source(ARGV[1], ARGV[2], ARGV[3]);
else if (mode == "import-plain-list")
    import_plain_list(ARGV[1], ARGV[2], ARGV[3], ARGV[4], ARGV[5], ARGV[6], ARGV[7]);
else if (mode == "extract-ip-cidr")
    extract_ip_cidr(ARGV[1], ARGV[2]);
else if (mode == "extract-ip-cidr-nft")
    exit(extract_ip_cidr_nft_elements(ARGV[1], ARGV[2], ARGV[3], ARGV[4] || "[]", ARGV[5] || "[]", ARGV[6] == "bypass") ? 0 : 1);
else if (mode == "has-domain-matchers")
    exit(has_domain_matchers(ARGV[1]) ? 0 : 1);
else if (mode == "has-rules")
    exit(has_rules(ARGV[1]) ? 0 : 1);
else {
    warn("Usage: routing/rulesets.uc <create-source|tag|patch-source|import-plain-list|extract-ip-cidr|extract-ip-cidr-nft|has-domain-matchers|has-rules> ...\n");
    exit(1);
}
