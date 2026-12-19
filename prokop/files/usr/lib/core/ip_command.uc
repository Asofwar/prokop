// Which `ip` program sets Prokop's policy routing (issue #28).
//
// The package depends on ip-full, and the TPROXY route and fwmark rule need
// iproute2 (`ip rule add fwmark M/M ... priority 105`, `route add local`).
// OpenWrt points /sbin/ip at the installed iproute2 variant; an update of
// BusyBox can point it back at BusyBox's own applet (openwrt/openwrt#6431),
// which knows neither the fwmark mask nor every route type. Prokop then
// failed half way through a start, with the kill-switch's only protection.
//
// resolve() picks the program once per process:
//  * `ip` from PATH, unless it is BusyBox;
//  * otherwise ip-full at its own path (/usr/libexec/ip-full, the target of
//    the OpenWrt alternatives link), when that is not BusyBox either;
//  * otherwise none: the caller refuses before it changes any route.
// Global links are never changed here.
//
// Result: { path, source, kind, reason, path_ip }
//  path    the program to run, or null
//  source  "path" | "ip_full" | null
//  kind    "iproute2" | "busybox" | "unknown" (of the chosen program, or of
//          `ip` from PATH when none is chosen)
//  reason  null | "path_ip_busybox" | "path_ip_missing" (why ip-full was
//          chosen, or why nothing was)
//  path_ip what `ip` in PATH resolves to ("" when there is none)
let fs = require("fs");

const IP_FULL_PATH = getenv("PROKOP_IP_FULL_PATH") || "/usr/libexec/ip-full";

let cached = null;

function as_string(value) {
    return value == null ? "" : "" + value;
}

function shell_quote(value) {
    return "'" + replace(as_string(value), "'", "'\\''") + "'";
}

function read_command(command) {
    let pipe = fs.popen(command, "r");
    if (!pipe)
        return "";
    let data = pipe.read("all");
    pipe.close();
    return as_string(data);
}

function path_ip() {
    let found = trim(read_command("command -v ip 2>/dev/null"));
    // `command -v` names a shell builtin or function without a slash.
    return substr(found, 0, 1) == "/" ? found : "";
}

function executable(path) {
    let st = path != "" ? fs.stat(path) : null;
    return st != null && st.type == "file" && (st.perm?.user_exec || st.perm?.group_exec || st.perm?.other_exec);
}

function basename(path) {
    let parts = split(as_string(path), "/");
    return parts[length(parts) - 1];
}

// What a program is: by its link target first (a BusyBox applet is a link
// to /bin/busybox), then by what `-V` prints. iproute2 prints
// "ip utility, iproute2-<version>"; BusyBox does not know -V and prints its
// banner.
function classify(path) {
    let target = fs.realpath(path);
    if (target != null && basename(target) == "busybox")
        return { kind: "busybox", version: "" };
    let output = read_command(shell_quote(path) + " -V 2>&1");
    if (match(output, /BusyBox/))
        return { kind: "busybox", version: "" };
    let version = match(output, /iproute2-([^ \t\r\n,]+)/);
    if (version != null)
        return { kind: "iproute2", version: version[1] };
    return { kind: "unknown", version: "" };
}

function resolve_uncached() {
    let found = path_ip();
    let found_kind = found != "" ? classify(found) : null;
    // A program Prokop cannot name keeps working as before: only BusyBox is
    // known to lack what the rules need.
    if (found_kind != null && found_kind.kind != "busybox")
        return { path: found, source: "path", kind: found_kind.kind, version: found_kind.version, reason: null, path_ip: found };

    let reason = found == "" ? "path_ip_missing" : "path_ip_busybox";
    if (executable(IP_FULL_PATH)) {
        let full = classify(IP_FULL_PATH);
        if (full.kind != "busybox")
            return { path: IP_FULL_PATH, source: "ip_full", kind: full.kind, version: full.version, reason, path_ip: found };
    }
    return { path: null, source: null, kind: found_kind?.kind, version: "", reason, path_ip: found };
}

function resolve() {
    if (cached == null)
        cached = resolve_uncached();
    return cached;
}

// The argument list with the chosen program in front; `ip` when none is
// chosen, so a read-only check fails the way it did before.
function argv(args) {
    let chosen = resolve().path;
    return [ chosen || "ip", ...args ];
}

// One sentence for the log and the start refusal.
function describe(result) {
    result = result || resolve();
    if (result.path == null) {
        if (result.reason == "path_ip_missing")
            return "No 'ip' command is found and " + IP_FULL_PATH + " is missing. Install package 'ip-full'.";
        return "'ip' (" + result.path_ip + ") is BusyBox, which cannot set Prokop's routing rules, and " + IP_FULL_PATH + " is missing. Install package 'ip-full'.";
    }
    if (result.source == "ip_full")
        return (result.reason == "path_ip_missing" ? "No 'ip' command is found in PATH" : "'ip' (" + result.path_ip + ") is BusyBox") +
            "; Prokop uses " + IP_FULL_PATH + ". Reinstall package 'ip-full' to restore the link.";
    return "'ip' is " + result.path + (result.kind == "iproute2" ? " (iproute2 " + result.version + ")" : "");
}

function reset() {
    cached = null;
}

return { resolve, argv, describe, reset, IP_FULL_PATH };
