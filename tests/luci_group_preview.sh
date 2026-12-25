#!/usr/bin/env bash
set -euo pipefail

# The server preview of the URLTest, Priority and level settings (issue #37)
# sends the values of the form as they are, saved or not, to group_preview,
# which tests/group_preview.sh checks against the generator. It must not write
# anything to uci. The real section.js runs on the LuCI model of
# tests/helpers/luci_form_harness.js.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
node - "$ROOT_DIR/tests/helpers/luci_form_harness.js" <<'NODE'
const assert = require('node:assert/strict');
const { createEnvironment, cliAnswers } = require(process.argv[2]);

const section = (name, type, values) => ({ '.name': name, '.type': type, '.anonymous': false, ...values });
const config = {
  rule: section('rule', 'section', { enabled: '1', action: 'connection', mixed_proxy_enabled: '0',
    community_lists: ['youtube'], selector_proxy_links: ['socks5://10.0.0.1:1080'] }),
  fastest: section('fastest', 'urltest', { section: 'rule', name: 'Fastest', check_interval: '3m', tolerance: '50',
    testing_url: 'https://www.gstatic.com/generate_204', idle_timeout: '30m', filter_mode: 'disabled' }),
  pg_main: section('pg_main', 'priority_group', { section: 'rule', name: 'Main' }),
  lvl_a: section('lvl_a', 'priority_level', { group: 'pg_main', name: 'First', order: '0', regex: ['Berlin'] }),
  lvl_b: section('lvl_b', 'priority_level', { group: 'pg_main', name: 'Second', order: '1', filter_mode: 'disabled' }),
};

(async () => {
  for (const version of ['24.10', '25.12']) {
    const calls = [];
    const fs = cliAnswers({
      group_preview: ([, rule, draft]) => {
        calls.push([rule, JSON.parse(draft)]);
        return { success: true, cached: true, nodes: ['Berlin 1', 'Paris 1'], levels: JSON.parse(draft).levels.map((level) => ({
          name: level.name, direct: false, before: [0], after: [1], left_out: { not_selected: [0] }, unknown_countries: 0,
          inactive: {} })) };
      },
    });
    const env = createEnvironment({ version, config, fs });
    const press = async (modal) => {
      const button = modal.map.root.querySelectorAll('button').find((node) => node.textContent === 'Preview servers');
      assert.ok(button, 'the settings have no preview button');
      await button.attrs.click();
      return modal.map.root.querySelectorAll('.fkp_group-preview__result')[0].textContent;
    };
    const rule = await env.openRule('rule');

    // URLTest: the transport stays filled in while its toggle is off.
    const urltest = await rule.openItemSettings('urltest', 'fastest');
    urltest.setValue('filter_mode', 'include');
    urltest.map.checkDepends();
    urltest.setValue('include_regex', ['Paris']);
    urltest.setValue('include_transports', ['grpc']);
    const text = await press(urltest);
    assert.match(text, /Servers now: 1, after the change: 1, in total: 2/);
    assert.match(text, /Added: 1Paris 1/);
    let [name, draft] = calls.pop();
    assert.equal(name, 'rule');
    assert.equal(draft.kind, 'urltest');
    assert.equal(draft.levels.length, 1);
    assert.equal(draft.levels[0].id, 'fastest');
    assert.equal(draft.levels[0].filter_mode, 'include');
    assert.deepEqual(draft.levels[0].include_regex, ['Paris']);
    assert.equal(draft.levels[0].include_proxy_parameters, '0');
    assert.deepEqual(draft.levels[0].include_transports, ['grpc']);

    urltest.close();

    // A level: the others as they are, this one from the form.
    const group = await rule.openItemSettings('priority_group', 'pg_main');
    const level = await group.openItemSettings('priority_level', 'lvl_b');
    level.setValue('filter_mode', 'include');
    level.map.checkDepends();
    level.setValue('server_name', ['Paris 1']);
    await press(level);
    [name, draft] = calls.pop();
    assert.equal(name, 'rule');
    assert.equal(draft.kind, 'priority');
    assert.equal(draft.group, 'pg_main');
    assert.deepEqual(draft.levels.map((l) => l.id), ['lvl_a', 'lvl_b']);
    assert.deepEqual(draft.levels[0].regex, ['Berlin']);
    assert.deepEqual(draft.levels[1].server_name, ['Paris 1']);
    level.close();

    // A level being added comes last and has no section yet.
    const added = await group.openItemSettings('priority_level', '', { adding: true });
    added.setValue('name', 'Third');
    await press(added);
    [, draft] = calls.pop();
    assert.deepEqual(draft.levels.map((l) => [l.id, l.name]), [['lvl_a', 'First'], ['lvl_b', 'Second'], ['', 'Third']]);
    added.close();

    // The group: its levels in the order of the list.
    await press(group);
    [, draft] = calls.pop();
    assert.deepEqual(draft.levels.map((l) => l.id), ['lvl_a', 'lvl_b']);
    group.close();

    assert.deepEqual(env.uci.data, config, 'the preview changed the configuration');
  }
  console.log('LuCI group preview checks passed');
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
NODE
