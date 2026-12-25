import { afterEach, describe, expect, it, vi } from 'vitest';

import { collectText, luciE } from '../../../../../helpers/tests/luciDom';
import { getTemporaryChoice } from '../../../../methods/custom/getDashboardSections';
import type { Prokop } from '../../../../types';
import {
  choiceSeconds,
  renderChoiceDuration,
  renderTemporaryChoice,
  setChoiceDuration,
} from '../temporaryChoice';

vi.mock('../../../../methods/shell', () => ({ ProkopShellMethods: {} }));
vi.mock('../../../../../helpers', () => ({}));
vi.mock('../../../../methods/custom/getConfigSections', () => ({
  getConfigSections: vi.fn(),
}));

afterEach(() => {
  vi.unstubAllGlobals();
  setChoiceDuration('main', '');
});

const outbounds = [
  { code: 'main-priority-p-out', displayName: 'Priority', selected: false },
  { code: 'node-a', displayName: 'Node %s A', selected: true },
] as Prokop.Outbound[];
const selector = (now: string) =>
  ({ code: 'main-out', value: { now } }) as Parameters<
    typeof getTemporaryChoice
  >[0];
const record = {
  node: 'node-a',
  previous: 'main-priority-p-out',
  until: 1_760_000_000,
  problem: null,
};
const section = (extra: Partial<Prokop.OutboundGroup> = {}) =>
  ({
    sectionName: 'main',
    code: 'main-out',
    withTagSelect: true,
    outbounds,
    ...extra,
  }) as Prokop.OutboundGroup;

// #36
describe('temporary choice of a server', () => {
  it('belongs to its selector while the selector stays on the server', () => {
    const at = (now: string, choice: object = record) =>
      getTemporaryChoice(selector(now), { 'main-out': choice }, outbounds);
    expect(at('node-a')).toEqual({
      nodeName: 'Node %s A',
      previousName: 'Priority',
      until: 1_760_000_000,
      previousMissing: false,
    });
    // The pin guard or a person moved the rule: nothing temporary is left.
    expect(at('node-b')).toBeUndefined();
    expect(
      getTemporaryChoice(
        selector('node-a'),
        { 'other-out': record },
        outbounds,
      ),
    ).toBeUndefined();
    expect(
      at('node-a', {
        ...record,
        previous: 'gone',
        problem: 'previous_missing',
      }),
    ).toMatchObject({ previousName: 'gone', previousMissing: true });
  });

  it('shows the server, the previous choice, the clients and the way back', () => {
    vi.stubGlobal('E', luciE);
    const temporaryChoice = getTemporaryChoice(
      selector('node-a'),
      { 'main-out': record },
      outbounds,
    );
    const back = vi.fn();
    const shown = collectText(
      renderTemporaryChoice(
        section({ temporaryChoice, clients: ['192.168.1.40'] }),
        back,
      ),
    );
    expect(shown).toMatch(/Temporary choice: Node %s A until .*\d{2}:\d{2}/);
    expect(shown).toContain('then back to Priority');
    expect(shown).toContain('applies to: 192.168.1.40');
    expect(shown).toContain('Return now');
    // A read-only session sees the state without the button.
    expect(
      collectText(renderTemporaryChoice(section({ temporaryChoice }))),
    ).not.toContain('Return now');
    const missing = collectText(
      renderTemporaryChoice(
        section({
          temporaryChoice: { ...temporaryChoice!, previousMissing: true },
        }),
        back,
      ),
    );
    expect(missing).toContain('is gone after an update');
    expect(missing).not.toContain('Return now');
  });

  it('counts the time until the deadline', () => {
    const now = new Date(2026, 11, 25, 22, 30, 0);
    const seconds = (value: string) => {
      setChoiceDuration('main', value);
      return choiceSeconds('main', now);
    };
    expect(seconds('')).toBe(0);
    expect(seconds('1800')).toBe(1800);
    expect(seconds('23:00')).toBe(1800);
    // A time that has passed is tomorrow's; the router takes a day at most.
    expect(seconds('07:00')).toBe(8.5 * 3600);
    expect(seconds('22:30')).toBe(86400);
    expect(choiceSeconds('other', now)).toBe(0);
  });

  it('says before the choice what it returns to and whom it concerns', () => {
    vi.stubGlobal('E', luciE);
    const shown = () =>
      collectText(
        renderChoiceDuration(section({ excludedClients: ['192.168.1.9'] })),
      );
    expect(shown()).not.toContain('Choose a server below');
    setChoiceDuration('main', '7200');
    expect(shown()).toContain('returns to Node %s A');
    expect(shown()).toContain('all devices except 192.168.1.9');
  });

  it('takes the duration from the list', () => {
    vi.stubGlobal('E', luciE);
    setChoiceDuration('main', '');
    const row = renderChoiceDuration(section({})) as unknown as {
      children: { children: { value: string; onchange?: () => void }[] }[];
    };
    // E() would listen to an event named "onchange": it must be a property.
    const select = row.children[0].children[1];
    select.value = '1800';
    select.onchange!();
    expect(choiceSeconds('main')).toBe(1800);
    select.value = 'time';
    select.onchange!();
    expect(choiceSeconds('main')).toBeGreaterThan(3400);
    expect(choiceSeconds('main')).toBeLessThanOrEqual(3600);
    setChoiceDuration('main', '');
  });
});
