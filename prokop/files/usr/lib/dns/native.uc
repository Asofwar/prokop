// One local listener per Native rule. sing-box picks it after matching the
// client's devices and lists. The upstream inbound bypasses those rules.
let fs = require("fs");
let common = require("core.common");
let native = require("config.native");
let durable = require("core.durable");
let state = (getenv("PROKOP_RUNTIME_STATE_DIR") || "/var/run/prokop") + "/native-dns.json";
const SERVICE = "prokop-native-dns";

function instances(sections) {
    let result = {};
    for (let section in sections) {
        if (!native.enabled(section))
            continue;
        let port = native.port(section);
        let sets = [];
        let tables = [ require("core.constants").NFT_TABLE_NAME ];
        if (native.protected_rule(section))
            unshift(tables, native.GUARD);
        for (let table in tables)
            for (let family in [ 4, 6 ])
                push(sets, family + "#inet#" + table + "#" + native.set_name(section, family));
        result["dns_" + port] = {
            command: [ "/usr/sbin/dnsmasq", "--keep-in-foreground", "--conf-file=/dev/null",
                "--pid-file=", "--no-hosts", "--no-resolv", "--cache-size=0", "--bind-interfaces",
                "--listen-address=" + native.DNS_LISTEN, "--port=" + port,
                "--server=" + native.DNS_UPSTREAM + "#1605", "--nftset=/#/" + join(",", sets) ],
            respawn: [ "3600", "5", "0" ]
        };
    }
    return result;
}

// A successful procd transaction only acknowledges the request. Wait for
// all managed instances to be up before accepting a new DNS path.
function started(rows) {
    for (let attempt = 0; attempt < 20; attempt++) {
        sleep(100);
        let pipe = fs.popen("ubus call service list " + common.shell_quote(sprintf("%J", { name: SERVICE })), "r");
        if (!pipe)
            return false;
        let text = pipe.read("all");
        if (pipe.close() != 0)
            continue;
        try {
            let active = json(text)[SERVICE]?.instances;
            let ready = true;
            for (let key in keys(rows))
                if (active?.[key]?.running !== true)
                    ready = false;
            if (ready)
                return true;
        }
        catch (e) { continue; }
    }
    return false;
}

function apply(rows, force) {
    if (!force && !length(rows) && !fs.stat(state))
        return true;
    if (length(rows) && system("dnsmasq --version 2>/dev/null | grep -q ' nftset '") != 0)
        return false;
    let request = sprintf("%J", { name: SERVICE, instances: rows });
    if (system("ubus call service set " + common.shell_quote(request) + " >/dev/null") != 0)
        return false;
    if (!length(rows))
        return fs.stat(state) == null || fs.unlink(state);
    if (!started(rows))
        return false;
    return durable.checked_replace(durable.temp_path(state), state, sprintf("%J", rows), 0600);
}

function prepare(sections) {
    let before = fs.stat(state) ? common.read_json_file(state) : {};
    if (type(before) != "object")
        return null;
    if (!apply(instances(sections))) {
        apply(before, true);
        return null;
    }
    return before;
}

return { instances, prepare, apply };
