#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
node - <<'NODE'
const fs = require('node:fs');
const assert = require('node:assert/strict');
const source = fs.readFileSync('luci-app-prokop/htdocs/luci-static/resources/view/prokop/recovery.js', 'utf8');
const tick = () => new Promise(resolve => setImmediate(resolve));
const E = (tag, attrs = {}, children = []) => ({
  tag, attrs, children, disabled: false,
  get textContent() { return this.children.map(c => c.textContent).join(' '); },
  set textContent(v) { this.children = [{ textContent: v }]; },
  replaceChildren(...nodes) { this.children = nodes; },
  appendChild(node) { this.children.push(node); },
  append(...nodes) { this.children.push(...nodes); }
});
const tree = n => [n, ...(n.children || []).flatMap(tree)];
const buttons = (n, name) => tree(n).filter(el => el.tag === 'button' && el.textContent === name);
const actions = n => buttons(n, 'Repair');
const status = n => tree(n).find(el => el.attrs?.role === 'status').textContent;
const check = (condition, available = false) => ({ condition, reason: condition, available, automatic:false, retry_after:0 });
const checks = {sing_box:check('missing', true),dns_monitor:check('wait_for_core'),dns_config:check('wait_for_core')};
let confirm = false, count = 0, fail = false, switches = [], events = [], answer = {};
const calls = [];
const api = {
  async exec(path,args) {
    calls.push([path,...args]);
    if (fail) throw Error('do not show rpc secrets');
    if (args[0] === 'get_health_status') {
      assert.equal(path,'/usr/libexec/prokop-ro');
      return {code:0, stdout:JSON.stringify({self_heal:{checks,switches,events}})};
    }
    assert.equal(path,'/usr/bin/prokop');
    return {code:0,stdout:JSON.stringify(answer)};
  }
};
const view = new Function('baseclass','fs','_','E','document','window',source)(
  {extend:v=>v},api,v=>v,E,{createTextNode:textContent=>({textContent})},
  {confirm:msg=>{count++;assert.match(msg,/dnsmasq/);return confirm;},setTimeout(){},clearTimeout(){}}
);
(async () => {
  const readonly = view.render(true);
  await tick();
  assert.equal(actions(readonly).length,0);
  assert.match(readonly.textContent,/sing-box/);
  assert.equal(calls.length,1);
  const ui = view.render(false);
  await tick();
  const refresh = () => buttons(ui,'Refresh')[0].onclick();
  assert.equal(actions(ui).length,1);
  assert.equal(actions(ui)[0].attrs.type,'button');
  // Process already recovered between the render and the click.
  checks.sing_box = check('healthy');
  await actions(ui)[0].onclick();
  assert(!calls.some(c=>c[1]==='health_repair'));
  assert.equal(actions(ui).length,0);
  assert.match(status(ui),/Skipped/);
  checks.sing_box = check('missing',true);
  await refresh();
  answer={status:'failed',reason:'still_down'};
  const button = actions(ui)[0];
  const first = button.onclick();
  assert(button.disabled);
  await button.onclick();
  await first;
  assert.equal(calls.filter(c=>c[1]==='health_repair').length,1);
  assert.deepEqual(calls.slice(-3).map(c=>c[1]),['get_health_status','health_repair','get_health_status']);
  assert.match(status(ui),/still failing/);
  checks.sing_box = check('healthy');
  checks.dns_config = check('drift',true);
  await refresh();
  await actions(ui)[0].onclick();
  assert.equal(count,1);
  assert(!calls.some(c=>c[2]==='dns_config'));
  confirm=true;
  answer={status:'failed',reason:'rolled_back'};
  await actions(ui)[0].onclick();
  assert.deepEqual(calls.at(-2),['/usr/bin/prokop','health_repair','dns_config','confirm']);
  assert.match(status(ui),/restored/i);
  checks.dns_config = check('healthy');
  checks.dns_monitor = {...check('missing'), reason:'rate_limit', retry_after:42, automatic:true};
  events=[{at:1700000015,action:'dns_monitor',result:'start_failed',automatic:true}];
  switches=[{at:1700000001,action:'priority',result:'recovery'},{at:1700000009,action:'dns',result:'failover'}];
  await refresh();
  assert.equal(actions(ui).length,0);
  assert.match(ui.textContent,/limit/i);
  assert.match(ui.textContent,/Priority/);
  assert.match(ui.textContent,/Self-Heal/);
  assert.match(ui.textContent,/42/);
  for(const reason of ['updating','restoring','stopped','busy','unknown']) {
    for(const k in checks) checks[k]=check(reason);
    await refresh();
    assert.equal(actions(ui).length,0);
  }
  checks.dns_monitor=check('missing',true);
  await refresh();
  fail=true;
  await actions(ui)[0].onclick();
  assert.equal(actions(ui).length,0);
  assert(!ui.textContent.includes('rpc secrets'));
  assert.match(status(ui), /unavailable/i);
  assert.equal(calls.filter(c=>c[1]==='health_repair').length,2);
  fail=false;
  await refresh();
  answer={status:'recovered',reason:'recovered'};
  await actions(ui)[0].onclick();
  assert.deepEqual(calls.at(-2),['/usr/bin/prokop','health_repair','dns_monitor']);
  assert.match(status(ui),/passed/);
  console.log('LuCI recovery permissions, duplicate click, guard, confirmation, rechecks, feedback and retry passed');
})().catch(e=>{console.error(e);process.exitCode=1;});
NODE
