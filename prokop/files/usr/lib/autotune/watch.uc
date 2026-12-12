// Optional application-level check of a configured public object. Keep
// only numeric measurements and reason codes in the group history.
let probe = require("autotune.probe");
let resolver = require("routing.resolve");
let groups = require("autotune.groups");

function judge(p, minimum) {
    let bytes = int(p.size_download || 0), ms = int(p.time_total_ms || 0);
    let rate = ms > 0 ? int(bytes * 1000.0 / ms) : null;
    let result = { status: "unknown", reason: "unverified", bytes, ms, bytes_per_second: rate };
    if (p.http_status && (p.http_status < 200 || p.http_status >= 300))
        return { ...result, reason: "http_status" };
    if (index([ "transfer_cut", "tls_failure", "tcp_reset", "http_transport_failure" ], p.class) >= 0)
        return { ...result, status: "failure", reason: p.class };
    if (p.class != "success" || p.cut_check != "passed" || !p.http_status || rate == null)
        return { ...result, reason: p.class == "success" ? "unverified" : p.class };
    if (rate < minimum) return { ...result, status: "failure", reason: "slow_transfer" };
    return { ...result, status: "success", reason: "passed" };
}

function identity(t) {
    return groups.fingerprint({ options: { host: t.host, large: t.large, minimum: t.watch_min_bps } });
}

function sample(t, scoped) {
    if (scoped || t.large == null || !t.watch_min_bps)
        return { status: "unknown", reason: scoped ? "source_scoped" : "missing_object" };
    let p = probe.probe({ host: t.host, production: true, ...t.large });
    if (!p.remote_ip || !resolver.is_fakeip(p.remote_ip))
        return { status: "unknown", reason: "path_unproven" };
    return judge(p, t.watch_min_bps);
}

// Only the scheduler advances the failure streak. An edit or an
// inconclusive sample breaks it. A page refresh never sends traffic.
function measure(targets, previous, scoped, at) {
    let samples = {}, degraded = false, unknown = false;
    for (let t in targets) {
        let key = identity(t);
        let old = previous ? previous[t.id] : null;
        let count = old && old.key == key ? int(old.failures) : 0;
        let result = sample(t, scoped);
        let failures = result.status == "failure" ? count + 1 : 0;
        samples[t.id] = { ...result, at, key, failures };
        if (failures >= 3) degraded = true;
        if (result.status == "unknown") unknown = true;
    }
    return { samples, degraded, unknown };
}

return { judge, identity, sample, measure };
