#!/usr/bin/env bash
set -euo pipefail
LIB="$(cd "$(dirname "${BASH_SOURCE[0]}")/../prokop/files/usr/lib" && pwd)"
W="$(mktemp -d)"
trap 'rm -rf "$W"' EXIT
# Exercise the real worker with a monotonic test clock and deterministic I/O.
python3 - "$LIB/singbox/priority.uc" "$W/test.uc" <<'PY'
import sys,re
from pathlib import Path
s=Path(sys.argv[1]).read_text().split('let mode = ARGV')[0]
for name,body in {
    'log_message':'',
    'now_seconds':'return now;',
    'clash_probe':'return {alive: tag_name != down, delay: 10};',
    'set_group_proxy':'push(switches, tag_name); return true;',
    'app_check_transfer':'calls++; return {status: outcomes[tag_name], reason: "test", bytes: 500, seconds: 1.5};'
}.items():
    s,n=re.subn(r'(^function '+name+r'\(.*?\) \{)\n[\s\S]*?^\}',r'\1 '+body+' }',s,flags=re.M)
    assert n==1
Path(sys.argv[2]).write_text('let now=0, down="", outcomes={}, calls=0, switches=[];\n'+s.split('\n',1)[1])
PY
cat >>"$W/test.uc" <<'UC'
function check(ok, msg) { if (!ok) die(msg + "\n"); }
let options = { app_check:"enforce", app_check_url:"https://test.example/data", app_check_stable:"1",
    app_check_failures:"2", app_check_recovery:"2", app_check_interval:"30", app_check_quarantine:"60",
    app_check_switches:"1", app_check_hold:"100" };
let profile = probe_verdict.app_check_profile("proxy", (k,d) => options[k] ?? d);
let group = normalize_group({ app_check:profile, probe_port:1234, probe_tag:"test",
    levels:[{outbounds:["A"]},{outbounds:["B"]}] }, "test");
check(group.app_check.stable.hold == 100, "profile round trip");
let state = init_group_state(group);
function tick(at) { now=at; tick_group(state, group); }
outcomes={A:"success",B:"inconclusive"};
tick(0);
outcomes.A="failure";
tick(30); tick(35);
check(calls == 2 && state.payload.app.A.failures == 1, "cached failures");
tick(60);
check(state.active=="A" && state.retained=="minimum_hold", "hold");
tick(100);
check(state.active=="A" && state.retained=="no_verified_alternative", "unknown candidate");
outcomes.B="success";
tick(130);
check(state.active=="B" && state.choice=="app_degraded", "verified replacement");
check(state.payload.observations.A.app_bytes==500 && state.payload.observations.A.app_seconds==1.5, "diagnostics");
outcomes.A="success";
tick(240);
check(state.active=="B" && state.retained=="", "rate limit");
down="B";
tick(245); tick(250);
check(state.active=="A" && state.choice=="transport_fallback", "availability beats rate and recovery");
down="";
tick(280);
check(!state.payload.app.A.blocked && state.payload.app.A.successes==2, "recovery");
outcomes.A="failure";
tick(310);
outcomes.A="inconclusive";
tick(340);
check(!state.payload.app.A.blocked && state.payload.app.A.failures==0, "unknown");
group.app_check.mode="observe";
outcomes.A="failure";
tick(370); tick(400);
check(!state.payload.app.A.blocked && state.active=="A" && state.payload.app.A.failures==2, "observe");
print("Priority stable checks passed\n");
UC
ucode -L "$LIB" "$W/test.uc"
