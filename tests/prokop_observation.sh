#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
lib=$PWD/prokop/files/usr/lib
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export PROKOP_LIB="$lib"
cat > "$tmp/test.uc" <<'UC'
let obs = require("diagnostics.observed_probe");
let probe = require("singbox.multi_probe");
let verdict = require("singbox.probe_verdict");
let scenario = require("config.scenario_plan");
function check(ok) { if (!ok) die("unexpected verdict"); }
let p = {host:"a.example",ip:"1.1.1.1",remote:"1.1.1.1",local:"10.0.0.1",port:50123,bound:50123,network:"tcp"};
let m = {host:p.host,sourceIP:p.local,destinationIP:p.ip,sourcePort:p.port,destinationPort:443,network:"tcp"};
let a = {id:"new",metadata:m,chains:["direct"]};
let b = {id:"other",metadata:{...m,host:"b.example",sourcePort:51123},chains:["wrong"]};
check(obs.correlate(p,[],[a,b])[0]=="direct");
check(!obs.correlate(p,["new"],[a]));
check(!obs.correlate(p,[],[a,a]));
check(!obs.correlate(p,[],[b]));
check(!obs.correlate(p,[],[{...a,metadata:{...m,host:"b.example"}}]));
check(!obs.correlate(p,null,[a]));
let list = probe.parse(["https://a.example 204","https://b.example 200,206"],"any");
let reported="302";
function run(url,code,budget) {
    check(budget==512);
    return verdict.classify(reported == "missing" ? 127 : 0, (code=="204"?"204":reported)+" 0 0.3",code,0);
}
let all = probe.observe(list,"all",1024,run);
check(all.status=="failure" && all.results[1].http_code=="302");
check(probe.observe(list,"any",1024,run).status=="success");
reported="206";
check(probe.observe(list,"all",1024,run).status=="success");
reported="missing";
check(probe.observe(list,"any",1024,run).status=="inconclusive");
check(!probe.parse(["https://a 1000"],"all"));
let rules={video:{action:"connection",groups:["fast"],options:{enabled:"1"}},ads:{action:"block",options:{enabled:"0"}}};
let entries=[{id:"video",action:"connection",options:{scenario_group:"fast"}},{id:"ads",action:"block",options:{enabled:"1"}}];
let delta=scenario.plan(rules,entries,false).changes;
check(length(delta)==2);
rules.video.groups=[];
check(scenario.plan(rules,entries,false).error=="group_unavailable");
rules.video.groups=["fast"];
rules.ads.protected=true;
check(scenario.plan(rules,entries,false).error=="protected_rule");
rules.ads.protected=false;
rules.dns={action:"dns",options:{enabled:"1"}};
rules.video.options.scenario_group="fast";
check(scenario.plan(rules,delta,true).error=="concurrent_change");
rules.ads.options.enabled="1";
let undo=scenario.plan(rules,delta,true).changes;
check(length(undo)==2 && undo[0].after.scenario_group==null && undo[1].after.enabled=="0" && rules.dns.options.enabled=="1");
print("passed\n");
UC
ucode -L "$lib" "$tmp/test.uc" | grep -Fx passed
# Local curl fixture exercises the actual process path without network access.
cat > "$tmp/curl" <<'SH'
#!/bin/sh
case " $* " in
  *" -V "*) echo 'Features: HTTP2';;
  *) printf '10.0.0.1|45000|1.1.1.1|0.1|0.2|204|1.1|0.5';;
esac
SH
chmod +x "$tmp/curl"
PATH="$tmp:$PATH" ucode -L "$lib" -e '
let p=require("diagnostics.observed_probe");
let capture=args=>args[0]=="curl"?"Features: HTTP2":"{}";
let https=p.request("a.example","1.1.1.1",false,capture);
let quic=p.request("a.example","1.1.1.1",true,capture);
if (https.http=="204" && https.tls && https.status=="ok" && !https.chains && quic.status=="unavailable") print("passed\n");
' | grep -Fx passed
