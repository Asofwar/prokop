#!/usr/bin/env bash
# group_preview shows what an unsaved URLTest or Priority group would take
# from the nodes of the applied configuration (issue #37). For every draft the
# answer must be the group the generator builds from the same settings.
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PROKOP_LIB="$ROOT_DIR/rust/src/router"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR:?}"' EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

# Everything the preview must not touch fails the test when it is called.
mkdir -p "$WORK_DIR/bin" "$WORK_DIR/empty"
for tool in uci curl dig nslookup sing-box; do
  printf '#!/bin/sh\necho "%s $*" >>"%s/called"\nexit 1\n' "$tool" "$WORK_DIR" >"$WORK_DIR/bin/$tool"
  chmod +x "$WORK_DIR/bin/$tool"
done

node - "$WORK_DIR" <<'JS'
const fs = require('fs');
const dir = process.argv[2];
const node = (tag, type, extra) => ({
  type, tag, server: `${tag.toLowerCase().replace(/\W+/g, '-')}.example`, server_port: 443,
  ...(type === 'hysteria2' ? { password: 'secret' } : { uuid: '00000000-0000-4000-8000-000000000001' }),
  tls: { enabled: true }, ...extra,
});
const nodes = [
  { type: 'urltest', tag: 'Automatic', outbounds: ['proxy-2'] },
  // The provider's group names the same server a second time.
  node('proxy-2', 'vless', { server: 'berlin-1.example', transport: { type: 'grpc' } }),
  node('Berlin 1', 'vless', { transport: { type: 'grpc' } }),
  node('Berlin 2', 'vless', { transport: { type: 'xhttp' } }),
  node('Paris 1', 'vless', { transport: { type: 'grpc' } }),
  node('Paris 2', 'vless', { transport: { type: 'xhttp' } }),
  node('Paris 3', 'hysteria2'),
  node('Tokyo trial', 'hysteria2'),
];
const grpc = { include_proxy_parameters: '1', include_transports: ['grpc'] };
const level = (id, options) => ({ id, name: id, ...options });
// The applied configuration, then the drafts of the rule editor.
const drafts = {
  applied: {
    urltest: { name: 'Fast', filter_mode: 'include', include_regex: ['Berlin'] },
    levels: [level('l1', { regex: ['Berlin'] }), level('l2', { filter_mode: 'disabled' })],
  },
  parameters: {
    urltest: { name: 'Fast', filter_mode: 'include', ...grpc },
    levels: [level('l1', grpc), level('l2', { filter_mode: 'exclude', exclude_regex: ['trial$'] })],
  },
  // The transport is filled in, but its toggle is off.
  disabled_toggle: {
    urltest: { name: 'Fast', filter_mode: 'include', include_regex: ['Paris'], include_proxy_parameters: '0', include_transports: ['grpc'] },
    levels: [level('l2', { regex: ['Paris'], include_transports: ['grpc'] }), level('l1', { filter_mode: 'disabled' })],
  },
  mixed: {
    urltest: { name: 'Fast', filter_mode: 'mixed', include_regex: ['Paris|Tokyo'], exclude_regex: ['trial'], exclude_proxy_parameters: '1', exclude_protocols: ['vless'] },
    levels: [
      level('l3', { regex: ['nothing like this'] }), level('l1', { server_name: ['Paris 3'] }),
      level('l4', { direct: '1', country: ['DE'] }), level('l2', { filter_mode: 'disabled' }),
    ],
  },
};
for (const [name, { urltest, levels }] of Object.entries(drafts)) {
  fs.writeFileSync(`${dir}/${name}.json`, JSON.stringify({
    settings: { '.name': 'settings', '.type': 'settings' },
    section: [{ '.name': 'proxy', '.type': 'section', enabled: '1', action: 'proxy', outbound_jsons: nodes.map((n) => JSON.stringify(n)) }],
    urltest: [{ '.name': 'ut1', '.type': 'urltest', section: 'proxy', ...urltest }],
    priority_group: [{ '.name': 'pg1', '.type': 'priority_group', section: 'proxy', name: 'Priority' }],
    priority_level: levels.map(({ id, ...options }, order) => ({ '.name': id, '.type': 'priority_level', group: 'pg1', order: `${order}`, ...options })),
  }));
  fs.writeFileSync(`${dir}/${name}.urltest`, JSON.stringify({ kind: 'urltest', levels: [{ id: 'ut1', ...urltest }] }));
  fs.writeFileSync(`${dir}/${name}.priority`, JSON.stringify({ kind: 'priority', group: 'pg1', levels }));
}
JS

for draft in applied parameters disabled_toggle mixed; do
  "$PROKOP_RUST_CORE" router-v1 singbox/generator "$PROKOP_LIB" generate-config-fixture \
    "$WORK_DIR/$draft.json" "$WORK_DIR/$draft.config" 127.0.0.1 >"$WORK_DIR/log" 2>&1 ||
    fail "$draft was not generated: $(cat "$WORK_DIR/log")"
done

export PROKOP_SECTION_CACHE_DIR="$WORK_DIR/applied.config.section-cache"
preview() {
  PATH="$WORK_DIR/bin:$PATH" "$PROKOP_RUST_CORE" cli group_preview "$@"
}
cp "$PROKOP_SECTION_CACHE_DIR/proxy.json" "$WORK_DIR/cache.before"
for draft in applied parameters disabled_toggle mixed; do
  for kind in urltest priority; do
    preview proxy "$(cat "$WORK_DIR/$draft.$kind")" >"$WORK_DIR/$draft.$kind.out" || fail "$draft $kind preview failed"
  done
done

node - "$WORK_DIR" <<'JS' || fail "the preview differs from the generated group"
const fs = require('fs');
const assert = require('assert');
const dir = process.argv[2];
const read = (file) => JSON.parse(fs.readFileSync(`${dir}/${file}`, 'utf8'));
const cache = (draft) => read(`${draft}.config.section-cache/proxy.json`);
const names = (tags) => tags.filter((tag) => tag !== 'direct-out');
const out = {};
for (const draft of ['applied', 'parameters', 'disabled_toggle', 'mixed']) {
  const built = cache(draft);
  // Tags and names differ only for the alias, which no group may take twice.
  const tag = (i) => built.urltestCandidateTags[i];
  const urltest = read(`${draft}.urltest.out`);
  const priority = read(`${draft}.priority.out`);
  assert.deepEqual(urltest.levels[0].after.map(tag), built.urltestGroups['proxy-urltest-ut1-out'].outbounds, draft);
  assert.deepEqual(
    priority.levels.map((l) => l.after.map(tag)),
    built.priorityGroups['proxy-priority-pg1-out'].levels.map((l) => names(l.outbounds)), draft);
  for (const l of [...urltest.levels, ...priority.levels]) {
    const all = [...l.after, ...Object.values(l.left_out).flat()].sort((a, b) => a - b);
    if (!l.direct) assert.deepEqual(all, urltest.nodes.map((_, i) => i), `${draft}: a node without a fate`);
  }
  out[draft] = { urltest: urltest.levels[0], levels: priority.levels, nodes: urltest.nodes };
}
const shown = (draft, list) => (list || []).map((i) => out[draft].nodes[i]);

const applied = out.applied.urltest;
assert.deepEqual(applied.before, applied.after, 'unchanged settings change nothing');
assert.equal(applied.left_out.duplicate.length, 1, 'the second name of a server is a duplicate');

const grpc = out.parameters;
assert.deepEqual(shown('parameters', grpc.urltest.after).slice(-1), ['Paris 1']);
assert.deepEqual(shown('parameters', grpc.levels[1].left_out.excluded), ['Tokyo trial']);
assert.equal(grpc.levels[1].left_out.higher_level.length, 2);
assert.deepEqual(grpc.urltest.inactive, {});

const off = out.disabled_toggle;
assert.deepEqual(shown('disabled_toggle', off.urltest.after), ['Paris 1', 'Paris 2', 'Paris 3']);
assert.deepEqual(off.urltest.inactive, { include_transports: 'toggle' });
assert.deepEqual(off.levels[0].inactive, { include_transports: 'toggle' });

const mixed = out.mixed;
assert.deepEqual(shown('mixed', mixed.urltest.after), ['Paris 3']);
assert.deepEqual(mixed.levels[0].after, [], 'an empty level is visible');
assert.equal(mixed.levels[0].before, null, 'a new level has no previous nodes');
assert.equal(mixed.levels[2].direct, true);
assert.deepEqual(mixed.levels[2].inactive, { include_countries: 'direct' });
JS

# A country nobody looked up yet is unknown, not a mismatch.
preview proxy '{"kind":"urltest","levels":[{"id":"ut1","filter_mode":"include","detect_server_country":"country_is","include_countries":["DE"]}]}' >"$WORK_DIR/country"
jq -e '.levels[0] | .after == [] and (.left_out | keys) == ["country_unknown"] and .unknown_countries == 7' "$WORK_DIR/country" >/dev/null ||
  fail "unknown countries: $(cat "$WORK_DIR/country")"

# No cache, bad settings and a rule that is no name.
preview other '{"kind":"urltest","levels":[{}]}' | jq -e '.success and .cached == false' >/dev/null || fail "a rule without a cache has no data"
refused() {
  local want="$1" out
  shift
  if out="$(preview "$@")"; then fail "accepted: $*"; fi
  printf '%s' "$out" | jq -e --arg want "$want" '.success == false and .error == $want and (.message | length) > 0' >/dev/null ||
    fail "expected $want: $out"
}
refused invalid_filter proxy '{"kind":"priority","levels":[{"regex":["("]}]}'
refused invalid_input ../proxy '{"kind":"urltest","levels":[{}]}'
refused invalid_input proxy 'not json'

cmp -s "$WORK_DIR/cache.before" "$PROKOP_SECTION_CACHE_DIR/proxy.json" || fail "the preview changed the cache"
[ ! -e "$WORK_DIR/called" ] || fail "the preview ran a command: $(cat "$WORK_DIR/called")"

echo "group preview checks passed"
