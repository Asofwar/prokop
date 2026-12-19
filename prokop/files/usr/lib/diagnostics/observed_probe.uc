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

// Where a failed request stopped, from curl's exit code and its timings
// (#27): a TLS timeout is told apart from a TCP one.
function failure_stage(code, tcp, tls, quic) {
    if (code == 6) return "dns_failed";
    if (code == 7) return "connect_failed";
    if (code == 28) return !quic && !tcp ? "tcp_timeout" : !tls ? "tls_timeout" : "http_timeout";
    if (index([35, 51, 53, 54, 58, 59, 60, 64, 66, 77, 80, 83, 90, 91], code) >= 0) return "tls_failed";
    if (code == 52 || code == 56) return "no_response";
    return "failed";
}

// opts (all optional, #27): path ("/" by default), method HEAD or GET (HEAD
// by default), max_bytes (GET only: a larger body stops the transfer after
// its status line arrived, curl exit 63), expect (HTTP codes that confirm
// the service; without it any answer counts). No key, cookie or .curlrc
// (-q) goes with the request.
function request(host, ip, quic, capture, opts) {
    opts = opts || {};
    let path = opts.path || "/";
    let get = opts.method == "GET";
    if (quic && !match(capture(["curl","-q","-V"]), /HTTP3/)) return {status:"unavailable"};
    let previous = snapshot(capture);
    let before = previous == null ? null : map(previous, c => c.id);
    let port = 42000 + (clock()[1] % 18000);
    let address = index(ip, ":") < 0 ? ip : "[" + ip + "]";
    let args = ["curl", "-q", "--globoff", "--max-time", "5", "--silent",
        ...(get ? ["--max-filesize", "" + (int(opts.max_bytes) > 0 ? int(opts.max_bytes) : 65536)] : ["--head"]),
        "--local-port", "" + port, "--resolve", host + ":443:" + address,
        "-o", "/dev/null", "-w", "%{local_ip}|%{local_port}|%{remote_ip}|%{time_connect}|%{time_appconnect}|%{http_code}|%{http_version}|%{time_total}",
        quic ? "--http3-only" : "--http1.1", "https://" + host + path];
    let at = time();
    let pipe = fs.popen(join(" ", map(args, common.shell_quote)) + " 2>/dev/null", "r");
    if (!pipe) return {status:"unavailable"};
    sleep(45);
    let during = snapshot(capture);
    let fields = split(pipe.read("all") || "", "|");
    let code = pipe.close();
    let chains = correlate({host,ip,port,local:fields[0],bound:int(fields[1] || 0),
        remote:fields[2],network:quic ? "udp" : "tcp"}, before, during);
    let tcp = quic ? null : fields[3] * 1.0 > 0;
    let tls = fields[4] * 1.0 > 0;
    let http = fields[5];
    // The status line arrived before the size limit stopped the body.
    let answered = code == 0 || (code == 63 && int(http) > 0);
    let status = index([2,4,48,127],code)>=0 ? "unavailable" :
        (answered && (!quic || fields[6] == "3") ? "ok" : "failed");
    let result = { at, status, curl_exit:code, address:fields[2], tcp, tls, http,
        version:fields[6], seconds:fields[7], chains, provenance:chains ? "observed" : "unknown" };
    if (status == "failed")
        result.failure = answered ? "not_http3" : failure_stage(code, tcp, tls, quic);
    if (type(opts.expect) == "array" && length(opts.expect) > 0)
        result.match = status == "ok" && int(http) > 0 ?
            (index(opts.expect, int(http)) >= 0 ? "expected" : "unexpected") : null;
    return result;
}
return { request, correlate, failure_stage };
