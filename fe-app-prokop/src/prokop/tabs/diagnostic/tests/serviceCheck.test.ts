import { describe, expect, it, vi } from 'vitest';

vi.mock('../../../methods', () => ({ ProkopShellMethods: {} }));

import { serviceTargetRows, serviceTargetVerdict } from '../serviceCheck';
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
