#!/usr/bin/env ucode
// One libuci cursor per operation. An edit uses the same compare-and-swap
// session as LuCI and the compatibility backend. Closing the pipe releases
// an uncommitted private copy. Never pass a setting through argv.
let fs = require("fs");
let uci = require("core.uci");
let session = null;
let prefix = "";
let methods = [ "get", "exists", "set", "add_list", "del_list", "delete" ];
let global_methods = [ "available", "load", "refresh", "get_all", "sections", "section_objects",
    "all_sections", "set_section", "rename", "add", "commit", "commit_option" ];

function query(op, args) {
    if (op == "rows") {
        let result = [];
        for (let name in uci.all_sections(args[0]))
            push(result, uci.get_all(args[0], name));
        return result;
    }
    if (op == "glob")
        return fs.glob(args[0]) || [];
    if (op == "close" && session) {
        session.close();
        session = null;
        prefix = "";
        return true;
    }
    if (op == "open") {
        if (session)
            return false;
        session = uci.session(...args);
        prefix = args[0] + ".";
        return session != null;
    }
    if (op == "save" || op == "conflict" || op == "changed")
        return session != null && session[op == "save" ? "commit" : op]();
    if (index(methods, op) >= 0) {
        let store = session && index(args[0], prefix) == 0 ? session : uci;
        return store[op](...args);
    }
    if (index(global_methods, op) >= 0)
        return uci[op](...args);
    die("unknown UCI operation");
}

while (true) {
    let line = fs.stdin.read("line");
    if (!line)
        break;
    let request = json(line);
    let value = query(request[0], slice(request, 1));
    fs.stdout.write(sprintf("%J\n", [ value ]));
    fs.stdout.flush();
}
if (session)
    session.close();
