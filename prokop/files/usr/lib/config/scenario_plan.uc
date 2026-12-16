// Store only the options actually changed. Null means the option was absent.
function plan(rules, entries, undo) {
    if (type(entries) != "array" || !length(entries) || length(entries) > 64)
        return {error:"invalid_scenario"};
    let seen = {}, changes = [];
    for (let item in entries) {
        let id = item.id;
        if (type(id) != "string" || !match(id,/^[A-Za-z0-9_]+$/) || seen[id] || !rules[id])
            return {error:"missing_or_duplicate_rule"};
        seen[id] = true;
        let r = rules[id];
        if (item.action != r.action) return {error:"rule_changed"};
        let change = {id, action:r.action, before:{}, after:{}};
        let desired = undo ? item.before : item.options;
        if (type(desired) != "object") return {error:"invalid_options"};
        for (let key, v in desired) {
            if (key != "enabled" && key != "scenario_group") return {error:"invalid_option"};
            let old = r.options[key] ?? null;
            if (undo && old !== item.after[key]) return {error:"concurrent_change"};
            if (key == "enabled") {
                if (old !== v && (r.protected || r.unsafe)) return {error:"protected_rule"};
                if (v != null && index(["0","1","on","off","yes","no","true","false"],v)<0)
                    return {error:"invalid_enabled"};

            }
            else if (v != null && index(r.groups,v)<0) return {error:"group_unavailable"};
            if (old === v) continue;
            change.before[key] = old;
            change.after[key] = v;
        }
        if (length(keys(change.after))) push(changes,change);
    }
    return {changes};
}
return {plan};
