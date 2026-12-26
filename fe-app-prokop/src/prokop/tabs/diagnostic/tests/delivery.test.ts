import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const shell = vi.hoisted(() => ({
  deliveryStatus: vi.fn(),
  temporaryNode: vi.fn(),
}));
const readonly = vi.hoisted(() => ({ on: false }));
const toast = vi.hoisted(() => vi.fn());
vi.mock('../../../methods', () => ({ ProkopShellMethods: shell }));
vi.mock('../../../services/accessMode.service', () => ({
  isReadonlyMode: () => readonly.on,
}));
vi.mock('../../../../helpers/showToast', () => ({ showToast: toast }));

import { collectInnerHtml, luciE } from '../../../../helpers/tests/luciDom';
import { initDelivery, renderDeliveryRule, verdictText } from '../delivery';
import type { Prokop } from '../../../types';

type Item = {
  tag: string;
  text?: string;
  innerHTML?: string;
  children: Item[];
  value?: string;
  disabled?: boolean;
  onclick?: () => Promise<void>;
};
const all = (node: unknown): Item[] => {
  const item = node as Item;
  return [item, ...item.children.flatMap(all)];
};
const textOf = (node: unknown) =>
  all(node)
    .map((item) => item.text ?? item.innerHTML ?? '')
    .filter(Boolean)
    .join(' ');

const HOST = 'rr1---sn-test.googlevideo.com';
const check = (
  overrides: Partial<Prokop.DeliveryCheck> = {},
): Prokop.DeliveryCheck => ({
  host: HOST,
  at: 1,
  result: 'recommend',
  reason: '',
  http: '',
  reserve: 'node-b',
  paths: [
    { node: 'node-a', name: 'A %s', mbps: 1.25, measured: 3, reason: '' },
    { node: 'node-b', name: 'B', mbps: 20, measured: 3, reason: '' },
  ],
  ...overrides,
});
const rule = (
  overrides: Partial<Prokop.DeliveryRule> = {},
): Prokop.DeliveryRule => ({
  section: 'video',
  label: 'Video',
  selector: 'video-out',
  problem: '',
  device: '192.168.1.50',
  host: '*.googlevideo.com',
  limit: 5,
  object: true,
  clients: ['192.168.1.0/24'],
  excluded: [],
  observed: [
    {
      host: HOST,
      name: 'A %s',
      at: 1,
      bytes: 1500000,
      mbps: 1.25,
      measured: 4,
      slow: 3,
      short: 2,
    },
  ],
  checks: [check()],
  ...overrides,
});

describe('Video delivery by CDN host', () => {
  beforeEach(() => vi.stubGlobal('E', luciE));
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.clearAllMocks();
    readonly.on = false;
  });

  it('keeps the observation apart from the checks and names both servers', () => {
    const text = textOf(renderDeliveryRule(rule()));
    expect(text).toContain('1.5 MB');
    expect(text).toContain('median of 4, slow: 3');
    expect(text.indexOf('median of 4')).toBeLessThan(
      text.indexOf('Checks by the router'),
    );
    expect(text).toContain(
      'Slow through A %s, faster through B in every round',
    );
    expect(text).toContain('median, rounds: 3');
    expect(text).toContain('It applies to: 192.168.1.0/24.');
  });

  it('offers a server only with a recommendation and never says more than was measured', () => {
    const verdict = (overrides: Partial<Prokop.DeliveryCheck>) =>
      verdictText(check({ reserve: '', ...overrides })).text;
    expect(verdict({ result: 'all_slow' })).toContain('will not help');
    expect(verdict({ result: 'not_confirmed' })).toBe(
      'The drop is not confirmed: A %s is fast enough',
    );
    expect(verdict({ result: 'unstable' })).toContain('no conclusion');
    expect(
      verdict({ result: 'no_data', reason: 'refused', http: '429' }),
    ).toContain('not confirmed: the host refused the request (HTTP 429)');
    expect(verdict({ result: 'no_data', reason: 'no_object' })).toBe(
      'The speed of the server is not confirmed: no public test file is set for these hosts',
    );
    // Only the code of the server in use is known.
    const reserveFailed = check({
      paths: [
        check().paths[0],
        { ...check().paths[1], mbps: null, measured: 0, reason: 'http_status' },
      ],
    });
    expect(
      textOf(renderDeliveryRule(rule({ checks: [reserveFailed] }))),
    ).not.toContain('HTTP');
    for (const result of [
      'all_slow',
      'not_confirmed',
      'unstable',
      'no_data',
    ] as const) {
      const nodes = all(
        renderDeliveryRule(rule({ checks: [check({ result, reserve: '' })] })),
      );
      expect(nodes.some(({ tag }) => tag === 'button')).toBe(false);
    }
    const short = rule({
      observed: [{ ...rule().observed[0], mbps: null, measured: 0, slow: 0 }],
      checks: [],
    });
    expect(textOf(renderDeliveryRule(short))).toContain(
      'Only short portions so far',
    );
  });

  it('chooses the reserve for a while and reports a refusal', async () => {
    const nodes = all(renderDeliveryRule(rule()));
    const button = nodes.find(({ tag }) => tag === 'button')!;
    const select = nodes.find(({ tag }) => tag === 'select')!;
    select.value = '1800';
    shell.temporaryNode.mockResolvedValue({
      success: true,
      data: { success: true },
    });
    await button.onclick!();
    expect(shell.temporaryNode).toHaveBeenCalledWith(
      'video-out',
      'node-b',
      1800,
    );
    expect(toast).toHaveBeenLastCalledWith(expect.any(String), 'success');
    shell.temporaryNode.mockResolvedValue({
      success: true,
      data: { success: false, error: 'already_selected' },
    });
    await button.onclick!();
    expect(toast).toHaveBeenLastCalledWith(
      'This server is chosen already',
      'error',
    );
    expect(button.disabled).toBe(false);

    readonly.on = true;
    const viewer = all(renderDeliveryRule(rule()));
    expect(viewer.some(({ tag }) => tag === 'button')).toBe(false);
  });

  it('shows names and hosts as text', () => {
    const evil = '<img src=x onerror=alert(1)>';
    const nodes = renderDeliveryRule(
      rule({
        label: evil,
        observed: [{ ...rule().observed[0], host: evil, name: evil }],
        checks: [
          check({
            host: evil,
            paths: check().paths.map((path) => ({ ...path, name: evil })),
          }),
        ],
      }),
    );
    expect(collectInnerHtml(nodes).join(' ')).not.toContain('<img');
    expect(textOf(nodes)).toContain(evil);
  });

  it('loads on opening and recovers from a failure', async () => {
    const button = {} as { onclick?: () => Promise<void>; disabled?: boolean };
    const container = luciE('div');
    const elements: Record<string, unknown> = {
      'delivery-refresh': button,
      'delivery-result': container,
    };
    vi.stubGlobal('document', {
      getElementById: (id: string) => elements[id],
    });
    shell.deliveryStatus.mockResolvedValue({ success: false, error: 'x' });
    initDelivery();
    expect(button.disabled).toBe(true);
    await vi.waitFor(() => expect(button.disabled).toBe(false));
    expect((container as unknown as HTMLElement).textContent).toContain(
      'Try again',
    );
    shell.deliveryStatus.mockResolvedValue({
      success: true,
      data: { rules: [rule({ problem: 'invalid_path' })] },
    });
    await button.onclick!();
    expect(textOf(container)).toContain(
      'the value of delivery_path is not valid',
    );
    shell.deliveryStatus.mockResolvedValue({
      success: true,
      data: { rules: [] },
    });
    await button.onclick!();
    expect(shell.deliveryStatus).toHaveBeenCalledTimes(3);
  });
});
