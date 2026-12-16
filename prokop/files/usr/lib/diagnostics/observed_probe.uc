// Only evidence from this probe's lifetime can confirm an outbound.
// A fast request can disappear before the controller answers.
let fs = require("fs");
let common = require("core.common");
let lib = getenv("PROKOP_LIB") || "/usr/lib/prokop";

function correlate(p, before, during) {
    if (!before || !during || !p.local || p.remote != p.ip || p.port != p.bound) return null;
    let hits = [];
    for (let c in during) {
        let m = c.metadata || {};
        if (m.sourceIP != p.local || int(m.sourcePort) != p.port ||
            lc(m.network || "") != p.network || int(m.destinationPort) != 443) continue;
        if (!c.id || index(before, c.id) >= 0 || lc(m.host || "") != lc(p.host) ||
            (m.destinationIP && m.destinationIP != p.ip) || !length(c.chains)) return null;
        push(hits, c.chains);
    }
    return length(hits) == 1 ? hits[0] : null;
}

function snapshot(capture) {
    let raw = capture(["ucode", "-L", lib, lib + "/diagnostics/runtime.uc", "clash-api", "get_connections"]);
    try {
        let list = json(raw).connections;
        return type(list) == "array" ? list : null;
    } catch (e) { return null; }
}

function request(host, ip, quic, capture) {
    if (quic && !match(capture(["curl","-q","-V"]), /HTTP3/)) return {status:"unavailable"};
    let previous = snapshot(capture);
    let before = previous == null ? null : map(previous, c => c.id);
    let port = 42000 + (clock()[1] % 18000);
    let address = index(ip, ":") < 0 ? ip : "[" + ip + "]";
    let args = ["curl", "-q", "--globoff", "--max-time", "5", "--head", "--silent",
        "--local-port", "" + port, "--resolve", host + ":443:" + address,
        "-o", "/dev/null", "-w", "%{local_ip}|%{local_port}|%{remote_ip}|%{time_connect}|%{time_appconnect}|%{http_code}|%{http_version}|%{time_total}",
        quic ? "--http3-only" : "--http1.1", "https://" + host + "/"];
    let at = time();
    let pipe = fs.popen(join(" ", map(args, common.shell_quote)) + " 2>/dev/null", "r");
    if (!pipe) return {status:"unavailable"};
    sleep(45);
    let during = snapshot(capture);
    let fields = split(pipe.read("all") || "", "|");
    let code = pipe.close();
    let chains = correlate({host,ip,port,local:fields[0],bound:int(fields[1] || 0),
        remote:fields[2],network:quic ? "udp" : "tcp"}, before, during);
    return { at, status: index([2,4,48,127],code)>=0 ? "unavailable" :
        (code == 0 && (!quic || fields[6] == "3") ? "ok" : "failed"),
        curl_exit:code, address:fields[2], tcp:quic ? null : fields[3] * 1.0 > 0,
        tls:fields[4] * 1.0 > 0, http:fields[5], version:fields[6], seconds:fields[7],
        chains, provenance:chains ? "observed" : "unknown" };
}
return { request, correlate };
