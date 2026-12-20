#!/usr/bin/env ucode
// Public CLI and module adapter. The legacy parser is loaded only when a
// complete operation cannot be performed by the installed Rust worker.
let fs = require("fs");
let common = require("core.common");
let as_string = common.as_string;
let rust_result = common.rust_result;
const GZIP_MAX_BYTES = int(getenv("PROKOP_SUBSCRIPTION_MAX_BYTES") || "16777216");
let last_placeholders_only = 0;
let parse_reject_reason = "";

function legacy() {
    return require("subscription.legacy_parser");
}

function normalized_placeholders_only() {
    return last_placeholders_only;
}

function last_parse_reject_reason() {
    return parse_reject_reason;
}

function json_decode_text(text) {
    try {
        return json(as_string(text));
    }
    catch (e) {
        return null;
    }
}

function write_json(value) {
    print(sprintf("%J", value), "\n");
}

function open_private_write(path) {
    let fh = fs.open(path, "w", 0600);
    if (fh == null)
        return null;
    if (!fs.chmod(path, 0600)) {
        fh.close();
        return null;
    }
    return fh;
}

function sibling_temp_path(near, kind) {
    let stamp = clock();
    return sprintf("%s.%s.%d.%d", as_string(near), kind, stamp[0], stamp[1]);
}

function valid_port(port) {
    let port_type = type(port);
    return (port_type == "int" || port_type == "double") && port >= 1 && port <= 65535 && int(port) == port;
}

function rust_outbound_valid(node) {
    return type(node) == "object" && type(node.type) == "string" && node.type != "" &&
        type(node.share_link) == "string" && node.share_link != "" && type(node.tag) == "string" &&
        type(node.server) == "string" && node.server != "" &&
        (valid_port(node.server_port) || (node.type == "hysteria2" &&
            type(node.server_ports) == "array" && length(node.server_ports) > 0));
}

function write_metadata_compact_json(store) {
    print("{");
    for (let i = 0; i < length(store.order); i++) {
        let key = store.order[i];
        if (i > 0)
            print(",");
        print(sprintf("%J", key), ":", sprintf("%J", store.values[key]));
    }
    print("}\n");
}

function validate_subscription(path) {
    let result = rust_result("validate-v1", [], [ path ]);
    return result?.kind === "validate" && type(result.valid) == "bool" ? result.valid : legacy().validate_subscription(path);
}

function runtime_outbounds_equal(left_path, right_path, without_names) {
    let mode = without_names ? "without-names" : "named";
    let result = rust_result("compare-v1", [ mode ], [ left_path, right_path ]);
    if (result?.kind === "compare" && type(result.equal) == "bool")
        return result.equal;

    return legacy().runtime_outbounds_equal(left_path, right_path, without_names);
}

function parse_share_link(line) {
    let result = rust_result("link-v1", [], [], as_string(line));
    if (result?.kind === "link" && type(result.placeholder) == "bool" && ("outbound" in result) &&
        (result.outbound == null || (!result.placeholder && rust_outbound_valid(result.outbound) &&
            result.outbound.share_link === line))) {
        parse_reject_reason = result.placeholder ? "placeholder" : "";
        return result.outbound;
    }
    let parser = legacy();
    let node = parser.parse_share_link(line);
    parse_reject_reason = parser.last_parse_reject_reason();
    return node;
}

function share_link_outbound(raw, tag) {
    let outbound = parse_share_link(raw);
    if (type(outbound) != "object")
        return false;

    outbound.tag = as_string(tag);
    delete outbound.share_link;
    delete outbound.remark;
    write_json(outbound);
    return true;
}

// One parser owns the entire response. A truncated stream or failed worker
// discards all of its output before the legacy parser retries the input.
function rust_normalize(mode, input_file, output_file, job) {
    let args = [ mode, "" + GZIP_MAX_BYTES ];
    let paths = [ input_file ];
    if (job) {
        args[0] = job.scheduled ? "without-names" : "named";
        let headers = fs.stat(job.headers);
        push(args, headers ? "headers" : "no-headers");
        if (headers)
            push(paths, job.headers);
        if (fs.stat(job.previous)?.size > 0)
            push(paths, job.previous);
    }
    let pipe = common.rust_pipe(job ? "prepare-v1" : "normalize-v1", args, paths);
    if (!pipe)
        return null;
    let first = match(pipe.read("line") || "", /^normalize-v1 (uri-list|clash-yaml|sing-box-json|unknown)\n$/);
    if (!first || (mode == "uri" && first[1] != "uri-list") || (mode == "clash" && first[1] != "clash-yaml")) {
        let status = pipe.close();
        if (status == 4)
            warn(sprintf("Subscription content unpacks to more than %d bytes; ignored\n", GZIP_MAX_BYTES));
        return status == 4 || status == 5 ? false : null;
    }

    let format = first[1];
    let nodes = [];
    let output = null;
    let bytes = 0, added = 0, wrote = true, trailer = null;
    if (format == "uri-list") {
        // Stream the most common format to keep peak memory independent of
        // the number of nodes. Retain the exact existing cache encoding.
        output = open_private_write(output_file);
        if (!output) {
            pipe.close();
            return false;
        }
        let header = "{\"version\":1,\"format\":\"uri-list\",\"outbounds\":[";
        if (job)
            header = "{ \"version\": 1, \"format\": \"uri-list\", \"outbounds\": [ ";
        bytes = length(header);
        wrote = output.write(header) === bytes;
    }
    while (wrote) {
        let line = pipe.read("line");
        if (line == null)
            break;
        if (substr(line, 0, 5) == "done ") {
            trailer = match(line, /^done (0|[1-9][0-9]*) (0|[1-9][0-9]*) (0|[1-9][0-9]*) ([01])\n$/);
            if (job && trailer) {
                let summary = json_decode_text(pipe.read("line"));
                if (summary?.version !== 1 || summary.kind !== "prepare" ||
                    type(summary.decoded) != "bool" || type(summary.unchanged) != "bool" ||
                    summary.metadata?.version !== 1 || (summary.unchanged && (!added || trailer[4] != "1")))
                    trailer = null;
                else
                    job.summary = summary;
            }
            if (pipe.read("line") != null)
                trailer = null;
            break;
        }
        let node = json_decode_text(line);
        if (type(node) != "object" || format == "unknown")
            break;
        if (output) {
            if (!rust_outbound_valid(node))
                break;
            let entry = (added ? (job ? ", " : ",") : "") + sprintf("%J", node);
            bytes += length(entry);
            wrote = output.write(entry) === length(entry);
        }
        else {
            push(nodes, node);
        }
        added++;
    }
    let complete = pipe.close() == 0 && trailer && int(trailer[1]) == added && (added || trailer[4] == "0");
    if (output) {
        if (complete && wrote) {
            let footer = "],\"skipped\":" + trailer[2] + ",\"placeholders\":" + trailer[3] + "}\n";
            if (job)
                footer = " ], \"skipped\": " + trailer[2] + ", \"placeholders\": " + trailer[3] + " }\n";
            bytes += length(footer);
            wrote = output.write(footer) === length(footer);
        }
        if (!output.close() || !wrote || fs.stat(output_file)?.size !== bytes) {
            fs.unlink(output_file);
            return false;
        }
        if (!complete || !added)
            fs.unlink(output_file);
    }
    if (!complete)
        return null;
    let skipped = int(trailer[2]), placeholders = int(trailer[3]);
    if (!added) {
        last_placeholders_only = placeholders;
        if (format != "unknown" && !output)
            fs.unlink(output_file);
        return false;
    }
    if (!output) {
        let feed = { version: 1, format };
        if (format == "sing-box-json")
            feed.outbounds = nodes;
        if (skipped || format == "clash-yaml")
            feed.skipped = skipped;
        if (placeholders || format == "clash-yaml")
            feed.placeholders = placeholders;
        if (format == "clash-yaml")
            feed.outbounds = nodes;
        if (!common.write_private_json_file(output_file, feed)) {
            fs.unlink(output_file);
            return false;
        }
    }
    return mode != "validated" || trailer[4] == "1";
}

// Length-prefixed chunks carry arbitrary binary data. A partial decoder
// never replaces the original download, even if its process returns zero.
function rust_gzip(input_file, output_file) {
    let pipe = common.rust_pipe("gunzip-v1", [ "" + GZIP_MAX_BYTES ], [ input_file ]);
    if (!pipe)
        return null;
    let file = null, bytes = 0, complete = false, written = true;
    if (pipe.read("line") === "gzip-v1\n") {
        file = open_private_write(output_file);
        if (!file) {
            pipe.close();
            return false;
        }
        while (true) {
            let line = pipe.read("line");
            if (line == null)
                break;
            if (line === "done " + bytes + "\n") {
                complete = bytes > 0 && pipe.read("line") == null;
                break;
            }
            if (!match(line, /^[1-9][0-9]*\n$/) || int(line) > 32768 || bytes + int(line) > GZIP_MAX_BYTES)
                break;
            let chunk = pipe.read(int(line));
            if (chunk == null || length(chunk) !== int(line))
                break;
            if (file.write(chunk) !== length(chunk)) {
                written = false;
                break;
            }
            bytes += length(chunk);
        }
        written = file.close() && written && fs.stat(output_file)?.size === bytes;
    }
    let status = pipe.close();
    if (status == 0 && complete && written)
        return true;
    if (file)
        fs.unlink(output_file);
    if (status == 4)
        warn(sprintf("Subscription content unpacks to more than %d bytes; ignored\n", GZIP_MAX_BYTES));
    return status == 4 || status == 5 || !written ? false : null;
}

function normalize_uri_list(input_file, output_file) {
    let answer = rust_normalize("uri", input_file, output_file);
    return answer !== null ? answer : legacy().normalize_uri_list(input_file, output_file);
}

function normalize_clash_yaml(input_file, output_file) {
    let answer = rust_normalize("clash", input_file, output_file);
    return answer !== null ? answer : legacy().normalize_clash_yaml(input_file, output_file);
}

function normalize_content_file(input_file, output_file) {
    let answer = rust_normalize("content", input_file, output_file);
    return answer !== null ? answer : legacy().normalize_content_file(input_file, output_file);
}

function normalize_content_validated(input_file, output_file) {
    last_placeholders_only = 0;
    let answer = rust_normalize("validated", input_file, output_file);
    if (answer !== null)
        return answer;
    let parser = legacy();
    let ok = parser.normalize_content_validated(input_file, output_file);
    last_placeholders_only = parser.normalized_placeholders_only();
    return ok;
}

function normalized_skipped_message(path) {
    let result = rust_result("warning-v1", [], [ path ]);
    return result?.kind === "warning" && type(result.message) == "string"
        ? result.message : legacy().normalized_skipped_message(path);
}

function metadata(mode, paths) {
    let result = rust_result("metadata-v1", [ mode ], paths);
    if (result?.kind !== "metadata" || result.mode !== mode || type(result.value) != "object")
        return null;
    if (mode == "ui" || mode == "extract")
        return result.value.version === 1 ? result.value : null;
    for (let key, value in result.value)
        if (type(value) != "string")
            return null;
    return result.value;
}

function metadata_headers_json(path) {
    let values = metadata("headers", [ path ]);
    if (values == null)
        return legacy().metadata_headers_json(path);
    write_metadata_compact_json({ order: keys(values), values });
    return true;
}

function metadata_body_json(path) {
    let values = metadata("body", [ path ]);
    if (values == null)
        return legacy().metadata_body_json(path);
    write_metadata_compact_json({ order: keys(values), values });
    return true;
}

function metadata_ui_json(path) {
    let result = metadata("ui", [ path ]);
    if (result == null)
        return legacy().metadata_ui_json(path);
    if (length(keys(result)) > 1)
        write_json(result);
    return true;
}

function metadata_extract_ui_json(headers, body) {
    let result = metadata("extract", [ headers, body ]);
    if (result == null)
        return legacy().metadata_extract_ui_json(headers, body);
    if (length(keys(result)) > 1)
        write_json(result);
    return true;
}

function extract_ui_metadata_file(headers, body, output_file) {
    let result = metadata("extract", [ headers, body ]);
    if (result == null)
        return legacy().extract_ui_metadata_file(headers, body, output_file);
    if (length(keys(result)) <= 1) {
        fs.unlink(output_file);
        return false;
    }
    let tmp = sibling_temp_path(output_file, "tmp");
    if (!common.write_private_json_file(tmp, result) || !fs.rename(tmp, output_file)) {
        fs.unlink(tmp);
        return false;
    }
    return true;
}

function try_decode_gzip_content_file(input_file) {
    // Avoid launching a process for the common, already uncompressed body.
    let input = fs.open(input_file, "r");
    if (!input)
        return false;
    let magic = input.read(2);
    input.close();
    if (magic == null || length(magic) < 2 || ord(magic, 0) != 0x1f || ord(magic, 1) != 0x8b)
        return false;

    let tmp = sibling_temp_path(input_file, "gunzip");
    let answer;
    try {
        answer = rust_gzip(input_file, tmp);
    }
    catch (e) {
        fs.unlink(tmp);
        return false;
    }
    if (answer === null)
        return legacy().try_decode_gzip_content_file(input_file);
    if (answer && fs.rename(tmp, input_file))
        return true;
    fs.unlink(tmp);
    return false;
}

function parse_subscription_source_entry(entry) {
    let result = rust_result("source-v1", [], [], as_string(entry));
    if (result?.kind === "source" && type(result.entry?.valid) == "bool" &&
        type(result.entry.url) == "string" && result.entry.user_agent === "" &&
        type(result.entry.error) == "string" &&
        (result.entry.valid ? (result.entry.url != "" && result.entry.error == "") :
            (result.entry.url == "" && result.entry.error != "")))
        return result.entry;
    return legacy().parse_subscription_source_entry(entry);
}

function parse_subscription_source_entry_tsv(entry) {
    let result = parse_subscription_source_entry(entry);
    if (!result.valid) {
        print(result.error, "\n");
        return false;
    }
    print(result.url, "\t", result.user_agent, "\n");
    return true;
}

function subscription_url_fragment(url) {
    let result = rust_result("fragment-v1", [], [], as_string(url));
    if (result?.kind !== "fragment" || type(result.text) != "string")
        return legacy().subscription_url_fragment(url);
    print(result.text);
    return true;
}

// Work exclusively on staging paths. The caller owns the UCI freshness
// check, publication, persistence, service locks and subsequent reload.
function prepare_download(body, headers, previous, output, metadata_file, scheduled) {
    last_placeholders_only = 0;
    let job = { headers, previous, scheduled };
    let valid = rust_normalize("validated", body, output, job);
    let decoded = false, unchanged = false, stored = true, links = true, placeholders = 0;
    if (valid !== null) {
        decoded = job.summary?.decoded === true;
        unchanged = valid && job.summary?.unchanged === true;
        placeholders = last_placeholders_only;
        let meta = job.summary?.metadata;
        if (!valid || !meta || length(keys(meta)) <= 1 || !common.write_private_json_file(metadata_file, meta))
            fs.unlink(metadata_file);
    }
    else {
        // On an unavailable or incomplete worker retry the original body
        // once. Do not mix results from different implementations.
        let parser = legacy();
        decoded = parser.try_decode_gzip_content_file(body);
        if (!parser.extract_ui_metadata_file(headers, body, metadata_file))
            fs.unlink(metadata_file);
        valid = parser.normalize_content_validated(body, output);
        placeholders = parser.normalized_placeholders_only();
        if (valid) {
            links = require("subscription.share_link").populate_subscription_file(output, true);
            stored = require("subscription.filter_identity").preserve_file(previous, output, true);
            unchanged = stored && fs.stat(previous)?.size > 0 &&
                parser.runtime_outbounds_equal(output, previous, scheduled);
        }
        else
            fs.unlink(metadata_file);
    }
    return { valid, decoded, unchanged, placeholders, stored, links };
}

function normalized_skipped_warning(path) {
    let message = normalized_skipped_message(path);
    if (message != "")
        print(message, "\n");

    return true;
}

function module_exports() {
    return {
        prepare_download,
        parse_share_link,
        parse_subscription_source_entry,
        validate_subscription,
        normalize_content_validated,
        normalized_skipped_message,
        normalized_placeholders_only,
        last_parse_reject_reason,
        try_decode_gzip_content_file,
        extract_ui_metadata_file,
        runtime_outbounds_equal
    };
}

if (sourcepath(1) != null && sourcepath(1) != "")
    return module_exports();

let mode = ARGV[0];
require("core.common").rust_dispatch("subscription/parser", sourcepath(), ARGV);
let ok = false;

if (mode == "validate-subscription")
    ok = validate_subscription(ARGV[1]);
else if (mode == "url-fragment")
    ok = subscription_url_fragment(ARGV[1]);
else if (mode == "share-link-outbound")
    ok = share_link_outbound(ARGV[1], ARGV[2]);
else if (mode == "normalize-uri-list")
    ok = normalize_uri_list(ARGV[1], ARGV[2]);
else if (mode == "normalize-clash-yaml")
    ok = normalize_clash_yaml(ARGV[1], ARGV[2]);
else if (mode == "normalize-content")
    ok = normalize_content_file(ARGV[1], ARGV[2]);
else if (mode == "normalize-content-validated")
    ok = normalize_content_validated(ARGV[1], ARGV[2]);
else if (mode == "try-decode-gzip-content")
    ok = try_decode_gzip_content_file(ARGV[1]);
else if (mode == "runtime-outbounds-equal")
    ok = runtime_outbounds_equal(ARGV[1], ARGV[2], ARGV[3] == "without-names");
else if (mode == "normalized-skipped-warning")
    ok = normalized_skipped_warning(ARGV[1]);
else if (mode == "metadata-headers-json")
    ok = metadata_headers_json(ARGV[1]);
else if (mode == "metadata-body-json")
    ok = metadata_body_json(ARGV[1]);
else if (mode == "metadata-ui-json")
    ok = metadata_ui_json(ARGV[1]);
else if (mode == "metadata-extract-ui-json")
    ok = metadata_extract_ui_json(ARGV[1], ARGV[2]);
else if (mode == "metadata-extract-ui-file")
    ok = extract_ui_metadata_file(ARGV[1], ARGV[2], ARGV[3]);
else if (mode == "parse-source-entry-tsv")
    ok = parse_subscription_source_entry_tsv(ARGV[1]);
else if (ARGV[0] && ARGV[1])
    ok = normalize_uri_list(ARGV[0], ARGV[1]);
else {
    warn("Usage: subscription/parser.uc validate-subscription <normalized-json>\n");
    warn("       subscription/parser.uc url-fragment <url>\n");
    warn("       subscription/parser.uc share-link-outbound <url> <tag>\n");
    warn("       subscription/parser.uc normalize-uri-list <input> <output>\n");
    warn("       subscription/parser.uc normalize-clash-yaml <input> <output>\n");
    warn("       subscription/parser.uc normalize-content <input> <output>\n");
    warn("       subscription/parser.uc normalize-content-validated <input> <output>\n");
    warn("       subscription/parser.uc try-decode-gzip-content <input>\n");
    warn("       subscription/parser.uc runtime-outbounds-equal <left> <right>\n");
    warn("       subscription/parser.uc normalized-skipped-warning <normalized-json>\n");
    warn("       subscription/parser.uc metadata-headers-json <input>\n");
    warn("       subscription/parser.uc metadata-body-json <input>\n");
    warn("       subscription/parser.uc metadata-ui-json <raw-json>\n");
    warn("       subscription/parser.uc metadata-extract-ui-json <headers> <body>\n");
    warn("       subscription/parser.uc metadata-extract-ui-file <headers> <body> <output>\n");
    warn("       subscription/parser.uc parse-source-entry-tsv <entry>\n");
    exit(2);
}

if (!ok)
    exit(1);
