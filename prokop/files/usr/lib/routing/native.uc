// Policy routes for single-interface Native rules. Keep the previous
// tables until reload succeeds: the old nft batch can still be restored.
let fs = require("fs");
let durable = require("core.durable");
let native = require("config.native");
let ip_command = require("core.ip_command");
let shell_quote = require("core.common").shell_quote;
let state = (getenv("PROKOP_RUNTIME_STATE_DIR") || "/var/run/prokop") + "/native-routes.json";

function read() {
    if (fs.stat(state) == null)
        return {};
    try {
        let rows = json(fs.readfile(state));
        if (type(rows) != "object")
            return null;
        for (let key, row in rows)
            if (type(row) != "object" || !match(row.dev, /^[a-zA-Z0-9_][a-zA-Z0-9_.-]{0,14}$/) ||
                !match(key, /^1[0-6][0-9]{4}$/) || key != "" + row.table ||
                row.mark != sprintf("0x%08x", 0x10000000 + int(key) - 100000))
                return null;
        return rows;
    }
    catch (e) { return null; }
}

function save(rows) {
    if (!length(rows))
        return fs.stat(state) == null || fs.unlink(state);
    return durable.checked_replace(durable.temp_path(state), state, sprintf("%J", rows), 0600);
}

function families() {
    return require("core.ipv6").available() ? [ "-4", "-6" ] : [ "-4" ];
}

function commands(row, family) {
    let ip = shell_quote(ip_command.resolve().path) + " " + family + " ";
    let table = " table " + row.table;
    return {
        ip,
        table,
        guard: " unreachable default metric 42760" + table + " proto 241",
        route: " default dev " + row.dev + table + " proto 241",
        rule: " pref 104 fwmark " + row.mark + table + " protocol 241"
    };
}

function remove(row) {
    for (let family in families()) {
        let c = commands(row, family);
        // Never flush a table: someone else may have added routes.
        for (let cmd in [ "rule del" + c.rule, "route del" + c.route, "route del" + c.guard ])
            system(c.ip + cmd + " 2>/dev/null");
    }
}

function rollback(before) {
    let current = read();
    // Never discard ownership of live routes if ip-full disappeared.
    if (current == null || (length(current) && !ip_command.resolve().path))
        return false;
    for (let key, row in current)
        if (!before[key])
            remove(row);
    return save(before);
}

function prepare(sections) {
    let before = read(), wanted = {}, all = {};
    if (before == null)
        return null;
    for (let key, row in before)
        all[key] = row;
    for (let section in sections) {
        let row = native.tunnel(section);
        if (!row)
            continue;
        let key = "" + row.table;
        if (all[key] && all[key].dev != row.dev)
            return null;
        wanted[key] = row;
        all[key] = row;
    }
    if (length(all) && !ip_command.resolve().path)
        return null;
    for (let key, row in wanted) {
        if (before[key])
            continue;
        // Never take over a table or policy used by another application.
        for (let family in families()) {
            let c = commands(row, family);
            if (system(c.ip + "route show" + c.table + " 2>/dev/null | grep -q .") == 0 ||
                system(c.ip + "rule show | grep -Eq 'fwmark " + row.mark + "|lookup " + key + "([[:space:]]|$)'") == 0)
                return null;
        }
    }
    if (!save(all))
        return null;
    for (let key, row in wanted) {
        for (let family in families()) {
            let c = commands(row, family);
            // The unreachable route stays when the tunnel disappears.
            // Recreate a missing device route on the next apply.
            let routes = c.ip + "route show" + c.table + " proto 241 2>/dev/null";
            let guard = before[key] && system(routes + " | grep -q '^unreachable default .*metric 42760'") == 0;
            let active = before[key] && system(routes + " | grep -Fq 'default dev " + row.dev + " '") == 0;
            let policy = before[key] && system(c.ip + "rule show pref 104 | grep -Fq 'fwmark " + row.mark + " lookup " + key + " proto 241'") == 0;
            if ((!guard && system(c.ip + "route add" + c.guard) != 0) ||
                (!active && system(c.ip + "route add" + c.route) != 0) ||
                (!policy && system(c.ip + "rule add" + c.rule) != 0)) {
                rollback(before);
                return null;
            }
        }
    }
    return { before, wanted };
}

return { prepare, rollback };
