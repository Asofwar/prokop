// Runs every route/owner case through routing/resolve resolve() directly
// and prints { case: result } as JSON.
const fs = require('fs'), path = require('path');
const [lib, work, casesFile] = process.argv.slice(2);
const cases = require(casesFile);
const config = fs.readFileSync(path.join(__dirname, 'prokop.uci'), 'utf8');
const { resolve } = require('./query');
const out = {};
for (const [name, rules, opts = {}] of cases) {
  const dir = path.join(work, name); fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, 'prokop'), config);
  const singbox = path.join(dir, 'config.json');
  if (rules) fs.writeFileSync(singbox, JSON.stringify({ route: { final: 'direct-out', rules: rules.map((r) => JSON.parse(JSON.stringify(r))) },
    outbounds: [
      { type: 'direct', tag: 'direct-out' },
      { type: 'vless', tag: 'main-out' },
      { type: 'direct', tag: 'youtube-out', routing_mark: Number(opts.mark || '0x01000001') },
      { type: 'direct', tag: 'discord-out', routing_mark: 0x01000002 },
    ] }));
  const fakeip = !(opts.dns && !opts.dns.startsWith('198.18.'));
  out[name] = resolve(rules ? JSON.parse(fs.readFileSync(singbox)) : null, config,
    {host: opts.host || 'www.youtube.com', ip: '142.250.1.1', fakeip});
}
console.log(JSON.stringify(out, null, 1));
