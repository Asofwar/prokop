import { afterEach, describe, expect, it, vi } from 'vitest';

const shell = vi.hoisted(() => ({
  serviceProbe: vi.fn(),
  routeTrace: vi.fn(),
  getClashApiConnections: vi.fn(),
}));
vi.mock('../../../methods', () => ({ ProkopShellMethods: shell }));

import {
  deviceConnection,
  deviceRows,
  initServiceCheck,
  serviceTargetRows,
  serviceTargetVerdict,
} from '../serviceCheck';
import type { Prokop } from '../../../types';

function target(
  overrides: Partial<Prokop.ServiceProbeTarget> = {},
): Prokop.ServiceProbeTarget {
  return {
    id: 'api',
    host: 'api.openai.com',
    path: '/v1/models',
    method: 'GET',
    expect: [401],
    dns: { address: '198.18.0.7', kind: 'FakeIP', provenance: 'observed' },
    https: {
      status: 'ok',
      tcp: true,
      tls: true,
      http: '401',
      match: 'expected',
      chains: ['proxy-node', 'openai'],
      provenance: 'observed',
    },
    quic: { status: 'unavailable' },
    verdict: 'ok',
    ...overrides,
  };
}

const row = (t: Prokop.ServiceProbeTarget, label: string) =>
  serviceTargetRows(t).find((r) => r.label === label);

describe('Service check', () => {
  it('confirms an API that answers 401 without a key', () => {
    const t = target();
    expect(serviceTargetVerdict(t)).toEqual({
      text: 'Answers as expected',
      tone: 'success',
    });
    expect(row(t, 'Request')?.value).toBe(
      'GET https://api.openai.com/v1/models',
    );
    expect(row(t, 'Request')?.note).toBe('Expected HTTP codes: 401');
    expect(row(t, 'DNS')?.value).toBe('FakeIP 198.18.0.7');
    expect(row(t, 'HTTP answer')).toMatchObject({
      value: '401, as expected',
      tone: 'success',
    });
    expect(row(t, 'Exit chain')).toMatchObject({
      value: 'proxy-node → openai',
      provenance: 'observed',
    });
    expect(row(t, 'QUIC')?.value).toBe(
      'Not available: curl on the router has no HTTP/3',
    );
  });

  it('warns with the actual code after a working TLS handshake', () => {
    const t = target({
      https: {
        status: 'ok',
        tcp: true,
        tls: true,
        http: '403',
        match: 'unexpected',
        chains: null,
      },
      verdict: 'unexpected_code',
    });
    expect(serviceTargetVerdict(t)).toEqual({
      text: 'Reachable, but the service answered 403 instead of 401',
      tone: 'warning',
    });
    expect(row(t, 'HTTP answer')).toMatchObject({
      value: '403 instead of 401',
      tone: 'warning',
    });
    expect(row(t, 'Connection')?.value).toBe('TCP and TLS established');
    // Without a matching connection the chain is never guessed.
    expect(row(t, 'Exit chain')).toMatchObject({
      value: 'Not confirmed',
      provenance: 'unknown',
    });
  });

  it('shows a TLS timeout apart from a TCP one', () => {
    const t = target({
      https: {
        status: 'failed',
        tcp: true,
        tls: false,
        http: '000',
        failure: 'tls_timeout',
        match: null,
      },
      verdict: 'tls_timeout',
    });
    expect(row(t, 'Connection')).toMatchObject({
      value: 'TCP established, TLS timed out',
      tone: 'error',
    });
    expect(row(t, 'HTTP answer')?.value).toBe('No answer');
    expect(serviceTargetVerdict(t).text).toBe('TLS handshake timed out');
  });

  it('does not ask without a DNS answer', () => {
    const t = target({
      dns: { address: null, kind: null, provenance: 'unknown' },
      https: { status: 'not_checked' },
      quic: { status: 'not_checked' },
      verdict: 'dns_failed',
    });
    expect(row(t, 'DNS')).toMatchObject({ value: 'No answer', tone: 'error' });
    expect(row(t, 'Connection')?.value).toBe('Not checked');
    expect(serviceTargetVerdict(t).text).toBe(
      'The name does not resolve on the router',
    );
  });
});

// Two clients, one domain, different rules (#35).
const TV = '192.168.1.40';
const PC = '192.168.1.50';
const open = (sourceIP: string, chains: string[], extra = {}) => ({
  chains,
  start: '2026-12-25T10:00:00.123456789+03:00',
  metadata: {
    sourceIP,
    host: 'www.youtube.com',
    network: 'tcp',
    destinationPort: '443',
    ...extra,
  },
});
const trace = (outbound: string | null, reason = '') =>
  ({
    target: { value: 'www.youtube.com' },
    rule: outbound
      ? { value: outbound, provenance: 'simulated' }
      : { value: null, provenance: 'unknown', reason },
    action: outbound
      ? { value: 'connection', provenance: 'simulated' }
      : { value: null, provenance: 'unknown' },
    outbound: outbound
      ? { value: outbound, provenance: 'simulated' }
      : { value: null, provenance: 'unknown' },
    dpi: { value: null, provenance: 'unknown' },
  }) as unknown as Prokop.RouteTrace;

describe('Service check for a device', () => {
  afterEach(() => vi.unstubAllGlobals());
  const connections = {
    connections: [
      open(TV, ['nl-1', 'tv-out']),
      open(PC, ['de-1', 'pc-out'], { host: 'WWW.youtube.com' }),
      open(PC, ['old', 'pc-out'], { host: 'other.example' }),
    ],
  };
  const observed = (device: string) =>
    deviceConnection(connections, device, 'www.youtube.com');

  it('takes only the connections of that device to that name', () => {
    expect(observed(TV)?.chains).toEqual(['nl-1', 'tv-out']);
    expect(observed(PC)?.chains).toEqual(['de-1', 'pc-out']);
    expect(observed('192.168.1.60')).toBeUndefined();
    const newer = {
      ...open(TV, ['nl-2', 'tv-out']),
      start: '2026-12-25T10:05:00Z',
    };
    expect(
      deviceConnection(
        { connections: [...connections.connections, newer] },
        TV,
        'www.youtube.com',
      )?.chains,
    ).toEqual(['nl-2', 'tv-out']);
  });

  it('reports a difference only for comparable data of one client', () => {
    const [expected, same] = deviceRows(trace('tv-out'), observed(TV));
    expect(expected).toMatchObject({
      label: 'Expected route',
      provenance: 'simulated',
    });
    expect(expected.note).toContain('tv-out');
    expect(same).toMatchObject({
      value: 'nl-1 → tv-out',
      provenance: 'observed',
      tone: 'neutral',
    });

    const other = deviceRows(trace('pc-out'), observed(TV))[1];
    expect(other.tone).toBe('warning');
    expect(other.note).toContain('Differs from the expected route');

    // QUIC, a rule by MAC address and a missing connection prove nothing.
    const quic = open(TV, ['nl-1', 'x-out'], { network: 'udp' });
    expect(deviceRows(trace('tv-out'), quic)[1].tone).toBe('neutral');
    const mac = deviceRows(trace(null, 'source_mac_rule'), observed(TV));
    expect(mac[0]).toMatchObject({
      value: 'Rule not calculated',
      provenance: 'unknown',
    });
    expect(mac[0].note).toContain('MAC address');
    expect(mac[1].tone).toBe('neutral');
    expect(deviceRows(trace('tv-out'), undefined)[1]).toMatchObject({
      value: 'No open connection now',
      provenance: 'unknown',
      tone: 'neutral',
    });
  });

  it('keeps the device in the session and recalculates when it changes', async () => {
    type Node = { value: string; textContent: string; children: unknown[] };
    const flat = (node: unknown): string =>
      Array.isArray(node)
        ? node.map(flat).join(' ')
        : node && typeof node === 'object'
          ? flat((node as Node).children)
          : String(node ?? '');
    vi.stubGlobal('E', (_tag: string, attrs: object, children: unknown) => ({
      ...attrs,
      children: [children],
    }));
    const store = new Map([['prokop.chosen-device', TV]]);
    vi.stubGlobal('window', {
      sessionStorage: {
        getItem: (key: string) => store.get(key) ?? null,
        setItem: (key: string, value: string) => void store.set(key, value),
      },
    });
    let shown: unknown[] = [];
    const device = {
      value: '',
      options: [] as Node[],
      appendChild(option: Node) {
        this.options.push(option);
      },
      onchange: () => undefined,
    };
    const run = {
      onclick: null as null | (() => Promise<void>),
      disabled: false,
    };
    const elements: Record<string, unknown> = {
      'service-check-run': run,
      'service-check-profile': { value: 'youtube' },
      'service-check-device': device,
      'service-check-result': {
        replaceChildren: (...nodes: unknown[]) => (shown = nodes),
      },
    };
    vi.stubGlobal('document', {
      getElementById: (id: string) => elements[id] ?? null,
    });
    shell.serviceProbe.mockResolvedValue({
      success: true,
      data: {
        profile: 'youtube',
        // The router itself goes a third way: no alarm.
        targets: [target({ host: 'www.youtube.com' })],
      },
    });
    shell.getClashApiConnections.mockResolvedValue({
      success: true,
      data: connections,
    });
    shell.routeTrace.mockImplementation(async (_host, source) => ({
      success: true,
      data: trace(source === TV ? 'tv-out' : 'pc-out'),
    }));

    initServiceCheck(async () => ({ [TV]: 'TV', [PC]: 'PC' }));
    expect(device.value).toBe(TV);
    await run.onclick!();
    expect(flat(shown)).toContain('nl-1 → tv-out');
    expect(flat(shown)).not.toContain('pc-out');
    expect(flat(shown)).not.toContain('Differs');
    expect(flat(shown)).toContain('The speed of video was not measured');

    device.value = PC;
    device.onchange();
    expect(shown).toEqual([]);
    expect(store.get('prokop.chosen-device')).toBe(PC);
    await run.onclick!();
    expect(shell.routeTrace).toHaveBeenLastCalledWith(
      'www.youtube.com',
      PC,
      'TCP',
      '443',
    );
    expect(flat(shown)).toContain('de-1 → pc-out');
    expect(flat(shown)).not.toContain('tv-out');
  });
});
