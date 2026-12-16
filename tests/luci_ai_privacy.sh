#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
node - "$ROOT/tests/helpers/luci_form_harness.js" <<'NODE'
const assert = require('node:assert/strict');
const { createEnvironment } = require(process.argv[2]);

function connection(overrides = {}) {
  return {
    '.name': 'ai', '.type': 'section', '.anonymous': false, enabled: '1',
    action: 'connection', selector_proxy_links: ['socks5://192.0.2.1:1080'],
    mixed_proxy_enabled: '0', kill_switch: 'yes', ...overrides,
  };
}

async function test(version) {
  function setup(rule = {}, settings = {}, earlier = {}) {
    return createEnvironment({ version, config: {
      settings: { '.name': 'settings', '.type': 'settings', intercept_client_dns: 'auto', ...settings },
      ...earlier, ai: connection(rule),
    } });
  }
  function select(modal, option, value) {
    modal.option(option).getUIElement('ai').setValue(value);
    modal.map.checkDepends();
  }

  const protectedRule = setup({ domain: 'openclaw.ai' });
  const locked = await protectedRule.openRule('ai');
  select(locked, 'dns_mode', 'native');
  await locked.save();
  assert.equal(protectedRule.uci.data.ai.dns_mode, 'native');
  assert.equal(protectedRule.uci.data.ai.kill_switch, 'yes');
  const native = setup({ domain: 'openclaw.ai', kill_switch: '0' });
  const editor = await native.openRule('ai');
  assert.equal(editor.active('dns_mode'), true);
  select(editor, 'dns_mode', 'native');
  await editor.save();
  assert.equal(native.uci.data.ai.dns_mode, 'native');
  const reopen = await native.openRule('ai');
  select(reopen, 'dns_mode', 'fakeip');
  await reopen.save();
  assert.equal(native.uci.data.ai.dns_mode || 'fakeip', 'fakeip');

  const saved = setup({ ai_privacy: 'claude' });
  const change = await saved.openRule('ai');
  select(change, 'action', 'bypass');
  await assert.rejects(change.save(), /Turn off the privacy profile/);
  assert.equal(saved.uci.data.ai.ai_privacy, 'claude');
  const unknown = setup({ ai_privacy: 'future' });
  const unsupported = await unknown.openRule('ai');
  await assert.rejects(unsupported.save(), /supported privacy profile/);
  assert.equal(unknown.uci.data.ai.ai_privacy, 'future');

  for (const enabled of ['1', '0']) {
    const env = setup({ ai_privacy: 'codex', enabled });
    const settings = await env.openSettings({ loaded: true });
    for (const [name, invalid, valid] of [
      ['dns_client_subnet', '192.0.2.0/24', ''],
      ['intercept_client_dns', '0', 'auto'],
      ['dont_touch_dhcp', '1', '0'],
    ]) {
      const option = settings.option(name);
      option.getUIElement('settings').setValue(invalid);
      assert.equal(option.isValid('settings'), enabled === '0', name);
      option.getUIElement('settings').setValue(valid);
      assert.equal(option.isValid('settings'), true, name);
    }
  }

  const env = setup();
  let modal = await env.openRule('ai');
  assert.equal(modal.option('ai_privacy').tab, 'advanced');
  assert.equal(modal.active('ai_privacy'), true);
  assert.equal(modal.active('_ai_privacy_claude'), false);
  await modal.save();
  assert.equal('ai_privacy' in env.uci.data.ai, false);
  for (const mode of ['claude', 'codex', 'both']) {
    modal = await env.openRule('ai');
    select(modal, 'ai_privacy', mode);
    assert.equal(modal.active('_ai_privacy_claude'), mode !== 'codex');
    assert.equal(modal.active('_ai_privacy_codex'), mode !== 'claude');
    assert.equal(JSON.parse(modal.option('_ai_privacy_claude').renderWidget().textContent).env.DISABLE_TELEMETRY, '1');
    assert.match(modal.option('_ai_privacy_codex').renderWidget().textContent, /\[analytics\]\nenabled = false/);
    await modal.save();
    assert.equal(env.uci.data.ai.ai_privacy, mode);
    assert.equal(env.uci.data.ai.kill_switch, 'yes');
    assert.equal(env.uci.data.ai.mixed_proxy_enabled, '0');
    assert.equal('_ai_privacy_claude' in env.uci.data.ai, false);
    assert.equal('_ai_privacy_codex' in env.uci.data.ai, false);
    const grid = (await env.openRules()).grid;
    const summary = grid.children.find((c) => c.option === '_conditions_summary').cfgvalue('ai');
    assert.equal(summary.includes('Claude Code'), mode !== 'codex');
    assert.equal(summary.includes('Codex'), mode !== 'claude');
  }
  modal = await env.openRule('ai');
  select(modal, 'kill_switch', '0');
  await assert.rejects(modal.save(), /Enable the VPN kill-switch/);
  assert.equal(env.uci.data.ai.ai_privacy, 'both');
  assert.equal(env.uci.data.ai.kill_switch, 'yes');
  select(modal, 'ai_privacy', '');
  await modal.save();
  assert.equal('ai_privacy' in env.uci.data.ai, false);
  assert.equal('kill_switch' in env.uci.data.ai, false);
  modal = await env.openRule('ai');
  select(modal, 'action', 'bypass');
  assert.equal(modal.active('ai_privacy'), false);

  for (const [rule, settings, earlier, reason] of [
    [{}, { intercept_client_dns: '0' }, {}, /Intercept client DNS/],
    [{}, { dont_touch_dhcp: '1' }, {}, /manage dnsmasq/],
    [{}, { dns_client_subnet: '192.0.2.0\/24' }, {}, /EDNS/],
    [{ ports: ['443'] }, {}, {}, /port filters/],
    [{ excluded_source_ip_cidr: ['192.0.2.2'] }, {}, {}, /device and port/],
    [{}, {}, { first: connection({ '.name': 'first', ai_privacy: 'claude' }) }, /already protects/],
    [{}, {}, { first: connection({ '.name': 'first' }) }, /above ordinary/],
  ]) {
    const conflict = setup(rule, settings, earlier);
    modal = await conflict.openRule('ai');
    select(modal, 'ai_privacy', 'both');
    await assert.rejects(modal.save(), reason);
    assert.equal('ai_privacy' in conflict.uci.data.ai, false);
  }
}

(async () => {
  for (const version of ['24.10', '25.12']) await test(version);
  console.log('luci_ai_privacy: PASS');
})().catch((error) => { console.error(error); process.exit(1); });
NODE
