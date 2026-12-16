// Manual observation through the isolated node selector, never an input
// to Priority or URLTest. Split the budget before starting any transfers.


function parse(lines, policy) {
    if (type(lines) != "array" || !length(lines) || length(lines) > 5 ||
        index(["all", "any"], policy) < 0) return null;
    let targets = [];
    for (let line in lines) {
        let m = match(trim(line), /^(https?:\/\/[^[:space:]]+)[ \t]+([1-5][0-9]{2}(,[1-5][0-9]{2})*)$/);
        if (!m || length(line) > 1024) return null;
        push(targets, { url: m[1], codes: split(m[2], ",") });
    }
    return targets;
}

function observe(targets, policy, budget, request) {
    let results = [], good = 0, bad = 0;
    let limit = int(budget / length(targets));
    for (let t in targets) {
        let r = request(t.url, t.codes[0], limit);
        if (r.reason == "http_status" && index(t.codes, r.http_code) >= 0)
            r = { ...r, status: "success", reason: "" };
        if (r.status == "success") good++;
        if (r.status == "failure") bad++;
        push(results, { ...t, ...r });
    }
    let status = policy == "all" ?
        (bad ? "failure" : good == length(results) ? "success" : "inconclusive") :
        (good ? "success" : bad == length(results) ? "failure" : "inconclusive");
    return { results, policy, status, mode: "observe" };
}
return { parse, observe };
