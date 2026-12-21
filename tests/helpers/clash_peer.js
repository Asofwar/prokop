#!/usr/bin/env node
// Stateful diagnostics/runtime and node-probe peers for selector recovery tests.
'use strict';

const fs = require('node:fs');
const env = process.env;
const [moduleOp, ...args] = process.argv.slice(2);
if (env.CLASH_LOG) {
  fs.appendFileSync(env.CLASH_LOG, [moduleOp, ...args].join(' ') + '\n');
  process.exit(0);
}
process.chdir(env.PIN_TEST_API || env.FAKE_CLASH_DIR);
const read = file => fs.existsSync(file) ? fs.readFileSync(file, 'utf8').trim() : '';
const save = (file, value) => fs.writeFileSync(file, String(value));
const take = file => {
  const [first, ...rest] = read(file).split(/\s+/);
  save(file, rest.join(' '));
  return first;
};
if (moduleOp !== 'clash-api') {
  fs.appendFileSync('checks', [moduleOp, ...args].join(' ') + '\n');
  const [status, rc] = { S: ['success', 0], F: ['failure', 1], I: ['inconclusive', 2] }[take('check-plan') || 'S'];
  console.log(JSON.stringify({status, reason: rc ? 'fixture' : ''}));
  process.exit(rc);
}
if (env.PIN_TEST_API) fs.appendFileSync('calls', args.join(' ') + '\n');
else fs.appendFileSync('clash.log', [moduleOp, ...args].join(' ') + '\n');
if (fs.existsSync('api.down') || fs.existsSync('clash-down')) process.exit(1);
const [op, tag, next] = args;
const data = JSON.parse(read('proxies.json'));
let stamp = Number(read('stamp'));
function commit() {
  save('proxies.json', JSON.stringify(data));
  if (env.PIN_TEST_API) save('stamp', stamp);
}
switch (op) {
  case 'get_proxies':
    for (const name of read('autobump').split(/\s+/).filter(Boolean)) {
      data.proxies[name].history = [{time: 't' + ++stamp, delay: 30}];
    }
    if (env.PIN_TEST_API) commit();
    console.log(JSON.stringify(data));
    break;
  case 'get_proxy_latency': {
    const fail = take('probe-plan') === 'F';
    data.proxies[tag].history = fail ? [] : [{time: 't' + ++stamp, delay: 40}];
    commit();
    if (fail) process.exit(1);
    console.log('{"delay":40}');
    break;
  }
  case 'get_connections':
    console.log(read('connections.json'));
    break;
  case 'set_group_proxy':
    if (!fs.existsSync('switch-ignored')) data.proxies[tag].now = next;
    commit();
    console.log('{"success":true}');
    break;
  case 'close_connection':
    console.log('{"success":true}');
    break;
  default:
    process.exit(1);
}
