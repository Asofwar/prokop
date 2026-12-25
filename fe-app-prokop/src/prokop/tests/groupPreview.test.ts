import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  collectInnerHtml,
  collectText,
  luciE,
} from '../../helpers/tests/luciDom';
import { attachGroupPreview, renderGroupPreview } from '../groupPreview';
import { Prokop } from '../types';

const { groupPreview } = vi.hoisted(() => ({ groupPreview: vi.fn() }));
vi.mock('../methods/shell', () => ({ ProkopShellMethods: { groupPreview } }));

afterEach(() => vi.unstubAllGlobals());

const level = (
  values: Partial<Prokop.GroupPreviewLevel>,
): Prokop.GroupPreviewLevel => ({
  name: 'Level',
  direct: false,
  before: null,
  after: [],
  left_out: {},
  unknown_countries: 0,
  inactive: {},
  ...values,
});

function render(
  preview: Partial<Prokop.GroupPreview>,
  draft: Partial<Prokop.GroupDraft> = {},
) {
  vi.stubGlobal('E', luciE);
  vi.stubGlobal('_', (text: string) => text);
  const nodes = renderGroupPreview(
    { success: true, cached: true, ...preview },
    { kind: 'priority', levels: [], ...draft },
  );
  return { text: collectText(nodes), html: collectInnerHtml(nodes), nodes };
}

describe('group preview', () => {
  it('shows what comes, what goes and why', () => {
    const { text } = render({
      nodes: ['Berlin', 'Paris', 'Tokyo trial', 'Oslo'],
      levels: [
        level({
          before: [0, 2],
          after: [0, 1],
          left_out: { excluded: [2], not_selected: [3] },
        }),
      ],
    });
    expect(text).toContain('Servers now: 2, after the change: 2, in total: 4');
    expect(text).toContain('Added: 1Paris');
    expect(text).toContain(
      'Removed: 1Tokyo trial (Excluded by the conditions)',
    );
    expect(text).toContain('Do not match the conditions: 1Oslo');
    expect(text).not.toContain('empty');
  });

  it('warns about empty levels, inactive conditions and unknown countries', () => {
    const { text } = render({
      nodes: ['Berlin'],
      levels: [
        level({
          inactive: { include_transports: 'toggle', exclude_regex: 'mode' },
          unknown_countries: 1,
          left_out: { country_unknown: [0] },
        }),
      ],
    });
    expect(text).toContain('Prokop will refuse this configuration');
    expect(text).toContain('The level is empty');
    expect(text).toContain(
      'Include by proxy parameters: Transport (the toggle is off); Exclude by regular expression (not used with the chosen server filtering)',
    );
    expect(text).toContain('Servers whose country is not known yet: 1.');
  });

  it('does not call a new level unchanged and accepts a direct one', () => {
    const { text } = render({
      nodes: ['Berlin'],
      levels: [level({ direct: true, name: 'Fallback' })],
    });
    expect(text).toContain('Fallback — Direct connection');
    expect(text).not.toContain('refuse');
    expect(text).not.toContain('Servers now');
  });

  it('opens the edited level only', () => {
    const { nodes } = render(
      { nodes: ['A'], levels: [level({ after: [0] }), level({ after: [0] })] },
      { current: 1 },
    );
    expect(
      nodes.map((node) => (node as unknown as { attrs: object }).attrs),
    ).toEqual([
      { class: 'fkp_group-preview__level' },
      { class: 'fkp_group-preview__level', open: true },
    ]);
  });

  it('says that there is no data without a cache', () => {
    expect(render({ cached: false }).text).toContain('No data');
  });

  it('never parses a server or level name as HTML', () => {
    const { html, text } = render({
      nodes: ['<img src=x>'],
      levels: [level({ name: '<b>', before: [], after: [0] })],
    });
    expect(text).toContain('<img src=x>');
    expect(html).toEqual([]);
  });

  it('drops the answer for values that were changed meanwhile', async () => {
    vi.stubGlobal('_', (text: string) => text);
    vi.stubGlobal('E', (...args: Parameters<typeof luciE>) =>
      Object.assign(luciE(...args), {
        replaceChildren(...nodes: unknown[]) {
          this.children = nodes;
        },
      } as { children: unknown[]; replaceChildren(...nodes: unknown[]): void }),
    );
    let answer = (_value: unknown) => {};
    groupPreview.mockReturnValue(new Promise((done) => (answer = done)));
    const events: Record<string, () => void> = {};
    const form = {
      appendChild: vi.fn(),
      addEventListener: (type: string, listener: () => void) => {
        events[type] = listener;
      },
    };
    const draft = { kind: 'urltest' as const, levels: [{ id: '' }] };
    attachGroupPreview(form as unknown as HTMLElement, 'main', () => draft);
    const block = form.appendChild.mock.calls[0][0];
    const pending = block.children[0].attrs.click();
    events['widget-change']();
    answer({ success: true, data: { success: true, cached: false } });
    await pending;
    expect(collectText(block)).not.toContain('No data');
    await block.children[0].attrs.click();
    expect(collectText(block)).toContain('No data');
  });
});
