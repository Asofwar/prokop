#!/usr/bin/env ucode

let fs = require("fs");
let common = require("core.common");

let as_string = common.as_string;

function starts_with(value, prefix) {
    value = as_string(value);
    prefix = as_string(prefix);
    return substr(value, 0, length(prefix)) == prefix;
}

function is_copyable_link(value) {
    value = lc(as_string(value));
    let prefixes = [
        "vless://", "vmess://", "trojan://", "ss://", "ssr://",
        "hysteria2://", "hy2://", "tuic://", "anytls://",
        "socks4://", "socks4a://", "socks5://", "socks5h://"
    ];
    for (let prefix in prefixes) {
        if (starts_with(value, prefix))
            return true;
    }
    return false;
}

function serialize_outbound_link(outbound) {
    let result = common.rust_result("serialize-v1", [], [], () => sprintf("%J", outbound));
    if (result?.kind === "serialize" && type(result.link) == "string")
        return result.link;
    return require("subscription.legacy_share_link").serialize_outbound_link(outbound);
}

function legacy_links(nodes) {
    let serialize = require("subscription.legacy_share_link").serialize_outbound_link;
    return map(nodes, node => is_copyable_link(node?.share_link) ? node.share_link : serialize(node));
}

function source_links(nodes) {
    if (!length(nodes))
        return [];
    let result = common.rust_result("share-v1", [ "data" ], [], () => sprintf("%J", nodes));
    if (result?.kind !== "share" || type(result.links) != "array" || length(result.links) != length(nodes))
        return legacy_links(nodes);
    for (let link in result.links)
        if (type(link) != "string")
            return legacy_links(nodes);
    return result.links;
}

function apply_links(nodes, links) {
    let changed = 0;
    for (let i = 0; i < length(nodes); i++) {
        if (links[i] != "" && type(nodes[i]) == "object" && nodes[i].share_link !== links[i]) {
            nodes[i].share_link = links[i];
            changed++;
        }
    }
    return changed;
}

function populate_subscription_links(subscription) {
    let nodes = subscription?.outbounds;
    return type(nodes) == "array" ? apply_links(nodes, source_links(nodes)) : 0;
}

function populate_subscription_file(path, legacy_only) {
    let result = legacy_only ? null : common.rust_result("share-v1", [ "file" ], [ path ]);
    let subscription;
    if (result?.kind === "share" && type(result.changed) == "int" && type(result.count) == "int" &&
        result.changed >= 0 && result.changed <= result.count &&
        (result.changed == 0 || (type(result.feed?.outbounds) == "array" &&
            result.count === length(result.feed.outbounds)))) {
        if (result.changed == 0)
            return true;
        subscription = result.feed;
    }
    else {
        subscription = common.read_json_file(path);
        if (!subscription)
            return false;
        let nodes = subscription.outbounds;
        if (type(nodes) != "array" || !apply_links(nodes, legacy_links(nodes)))
            return true;
    }

    let stamp = clock();
    let tmp_path = sprintf("%s.%d.%d.tmp", path, stamp[0], stamp[1]);
    // Created 0600: the copy holds every share link with its credentials,
    // and is never readable by others, not even until a later chmod (U4).
    if (!common.write_private_json_file(tmp_path, subscription)) {
        fs.unlink(tmp_path);
        return false;
    }

    if (!fs.rename(tmp_path, path)) {
        fs.unlink(tmp_path);
        return false;
    }

    return true;
}

function populate_subscription_dir(path) {
    path = as_string(path);
    let ok = true;
    for (let file_path in fs.glob(path + "/*.json"))
        if (!populate_subscription_file(file_path))
            ok = false;

    return ok;
}

return {
    serialize_outbound_link,
    source_links,
    is_copyable_link,
    populate_subscription_links,
    populate_subscription_file,
    populate_subscription_dir
};
