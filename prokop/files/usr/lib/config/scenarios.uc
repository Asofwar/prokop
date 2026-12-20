#!/usr/bin/env ucode
let fs = require("fs");
require("core.common").rust_dispatch("config/scenarios", sourcepath(), ARGV);
let c = require("experiments.common");
let u = require("core.uci");
let connections = require("config.connections");
let tags = require("singbox.constants");
let plan = require("config.scenario_plan").plan;
const DIR = getenv("PROKOP_SCENARIO_DIR") || "/etc/prokop/scenarios";
const FILE = DIR + "/index.json";
const LIB = getenv("PROKOP_LIB") || "/usr/lib/prokop";
const CONFIG = getenv("PROKOP_CONFIG_FILE") || "/etc/config/prokop";
const UCI = getenv("PROKOP_UCI_BIN") || "uci";
function flag(v) { return index(["on","yes","1","true"],lc(c.value(v))) >= 0; }

function inventory() {
    let rules = {};
    let sections = u.section_objects("prokop","section");
    let guarded = false;
    for (let s in sections) if (flag(s.kill_switch)) guarded = true;
    for (let s in sections) {
        let id = s[".name"];
        let groups = [];
        if (s.action == "connection") {
            for (let g in connections.urltests(s))
                push(groups,tags.outbound_tag(id + "-urltest" + (g == "urltest" ? "" : "-" + g)));
            for (let g in connections.priority_groups(s)) {
                let direct = false;
                for (let l in connections.priority_levels(g))
                    if (connections.priority_level_direct(g,l)) direct = true;
                if (!direct) push(groups,tags.outbound_tag(id + "-priority-" + g));
            }
        }
        rules[id] = {label:s.label || id, action:s.action, groups,
            protected:flag(s.kill_switch), unsafe:guarded && s.action == "bypass",
            options:{enabled:s.enabled ?? null, scenario_group:s.scenario_group ?? null}};
    }
    return rules;
}

function digest(file) {
    let r = c.capture(["sha256sum",file]);
    let hash = split(r.output," ")[0];
    return r.code == 0 && match(hash,/^[a-f0-9]{64}$/) ? hash : "";
}

// One private UCI package, then the same guarded transaction as autotune.
// The undo journal and its changes are committed in the same file.
function commit(dir, hash, changes, journal) {
    let file = dir + "/scenario";
    if (!fs.mkdir(dir + "/save",0700) || !fs.writefile(file,fs.readfile(CONFIG)) || digest(file) != hash)
        return c.fail("config_changed");
    let base = [UCI,"-c",dir,"-t",dir + "/save"];
    let put = (key,v) => c.capture([...base, v == null ? "delete" : "set",
        "scenario." + key + (v == null ? "" : "=" + v)]).code == 0;
    for (let row in changes)
        for (let key,v in row.after)
            if (!put(row.id + "." + key,v)) return c.fail("uci_failed");
    if (!put("settings.scenario_active",journal == null ? null : sprintf("%J",journal)) ||
        c.capture([...base,"commit","scenario"]).code != 0) return c.fail("uci_failed");
    let answer = c.capture(["ucode","-L",LIB,LIB + "/config/snapshots.uc","apply",file,hash]);
    let result = json(answer.output);
    return result.status == "success" ? {success:true} : c.fail(result.reason || result.status);
}

function work(mode,name,payload) {
    let hash = digest(CONFIG);
    let state = u.get("prokop.settings.scenario_active");
    let active = state ? json(state) : null;
    if (mode == "expire" && (!active?.until || time() < active.until)) return {success:true};
    let saved = fs.stat(FILE) ? c.read(FILE,null) : {};
    if (type(saved) != "object") return c.fail("storage_error");
    let rules = inventory();
    if (mode == "list") return {success:true,rules,saved,active};
    let undo = mode == "return" || mode == "expire";
    if (!undo && (!length(trim(name)) || length(name)>64 || match(name,/[[:cntrl:]]/)))
        return c.fail("invalid_name");
    if (mode == "remove") {
        if (!saved[name] || active?.name == name) return c.fail("scenario_busy");
        delete saved[name];
        return c.write(FILE,saved,true) ? {success:true} : c.fail("storage_error");
    }
    if (undo && !active) return c.fail("no_scenario");
    if (!undo && active) return c.fail("scenario_busy");
    let entries = undo ? active.changes : mode == "save" ? json(payload) : saved[name];
    let result = plan(rules,entries,undo);
    if (result.error) return c.fail(result.error);
    if (mode == "save") {
        if (!length(result.changes)) return c.fail("no_change");
        if (saved[name] || length(keys(saved))>=32 || length(payload)>16384) return c.fail("name_or_limit");
        saved[name] = entries;
        return c.write(FILE,saved,true) ? {success:true} : c.fail("storage_error");
    }
    if (!hash || digest(CONFIG) != hash) return c.fail("config_changed");
    let pending = c.capture([UCI,"changes","prokop"]);
    if (pending.code || trim(pending.output) || require("autotune.lock").held()) return c.fail("pending_changes");
    if (!undo && (!length(result.changes) || trim(c.capture(["ubus","list","session"]).output) != "session"))
        return c.fail(length(result.changes) ? "management_unavailable" : "no_change");
    if (mode == "preview") return {success:true, changes:result.changes, hash};
    if (!undo && mode != "apply") return c.fail("invalid_action");
    let options = undo ? {} : json(payload);
    let seconds = int(options.seconds || 0);
    if (!undo && (options.hash != hash || sprintf("%J",options.changes) != sprintf("%J",result.changes) ||
        index([0,300,900,3600],seconds)<0)) return c.fail("preview_expired");
    let journal = undo ? null : {name,changes:result.changes,until:seconds ? time()+seconds : 0};
    let dir = trim(c.capture(["mktemp","-d","/tmp/prokop-scenario.XXXXXX"]).output);
    if (!match(dir,/^\/tmp\/prokop-scenario\.[a-zA-Z0-9]+$/)) return c.fail("storage_error");
    let answer;
    try { answer = commit(dir,hash,result.changes,journal); }
    catch(e) { answer = c.fail("apply_failed"); }
    system(["rm","-rf",dir]);
    return answer;
}
if (!c.directory(DIR) || !c.locks.acquire(DIR+"/lock",c.self())) c.reply(c.fail("scenario_busy"));
let reply;
try { reply = work(ARGV[1],c.value(ARGV[2]),c.value(ARGV[3])); }
catch(e) { reply = c.fail("invalid_scenario"); }
c.locks.release(DIR+"/lock",c.self());
c.reply(reply);
