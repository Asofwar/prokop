import { afterEach, describe, expect, it, vi } from 'vitest';

import {
  collectInnerHtml,
  collectText,
  luciE,
  type FakeLuciNode,
} from '../../../../../helpers/tests/luciDom';
import { Prokop } from '../../../../types';
import { renderSections } from '../renderSections';

vi.mock('../../../../../icons', () => ({
  renderLoaderCircleIcon24: () => '',
  renderInfoIcon24: () => '',
}));
vi.mock('../../../../../helpers', () => ({ svgEl: () => '' }));

afterEach(() => vi.unstubAllGlobals());

// FE-1: a subscription provider controls profile-title, announce and node
// names. LuCI's E() parses a bare string child as HTML, so all of it must be
// handed over as text.
describe('dashboard sections with hostile subscription text', () => {
  it('renders provider metadata and node names as text', () => {
    vi.stubGlobal('E', luciE);
    const payload = '<img src=x onerror=alert(1)>';
    const node: Prokop.Outbound = {
      code: 'node-a',
      displayName: `${payload} Node`,
      latency: 30,
      type: 'VLESS',
      selected: true,
    };

    const rendered = renderSections({
      loading: false,
      failed: false,
      section: {
        code: 'proxy',
        sectionName: 'main',
        displayName: `${payload} Section`,
        outbounds: [node],
        withTagSelect: true,
        subscriptionMetadata: [
          {
            version: 1,
            title: `${payload} Title`,
            announce: `${payload} Announce`,
            traffic: { used: 1, total: 2 },
          },
        ],
      } as Prokop.OutboundGroup,
      onTestLatency: () => {},
      onChooseOutbound: () => {},
      onShowUrlTestInfo: () => {},
      onShowPriorityInfo: () => {},
      onUpdateSubscription: () => {},
      latencyFetching: false,
      subscriptionUpdating: false,
      isPriorityMembersExpanded: () => false,
      onPriorityMembersToggle: () => {},
    });

    const html = collectInnerHtml(rendered);
    expect(html.filter((value) => value.includes('<'))).toEqual([]);
    const text = collectText(rendered);
    expect(text).toContain(`${payload} Title`);
    expect(text).toContain(`${payload} Announce`);
    expect(text).toContain(`${payload} Node`);
  });
});

describe('grouping of the nodes', () => {
  it('shows the stored grouping and regroups when it changes', () => {
    vi.stubGlobal('E', luciE);
    const stored = new Map<string, string>();
    vi.stubGlobal('localStorage', {
      getItem: (key: string) => stored.get(key) ?? null,
      setItem: (key: string, value: string) => stored.set(key, value),
    });
    const node = (code: string, displayName: string): Prokop.Outbound => ({
      code,
      displayName,
      latency: 30,
      type: 'VLESS',
      selected: false,
    });
    const render = () => {
      const rendered = renderSections({
        loading: false,
        failed: false,
        section: {
          code: 'proxy',
          sectionName: 'main',
          displayName: 'Main',
          outbounds: [node('a', '🇩🇪 Berlin'), node('b', '🇫🇷 Paris')],
          withTagSelect: true,
        } as Prokop.OutboundGroup,
        onTestLatency: () => {},
        onChooseOutbound: () => {},
        onShowUrlTestInfo: () => {},
        onShowPriorityInfo: () => {},
        onUpdateSubscription: () => {},
        latencyFetching: false,
        subscriptionUpdating: false,
        isPriorityMembersExpanded: () => false,
        onPriorityMembersToggle: () => {},
      });
      const all = (root: FakeLuciNode): FakeLuciNode[] => [
        root,
        ...root.children.flatMap(all),
      ];
      const find = (test: (item: FakeLuciNode) => boolean) =>
        all(rendered as unknown as FakeLuciNode).filter(test);
      return {
        select: find(
          ({ attrs }) => attrs['aria-label'] === 'Group nodes',
        )[0] as unknown as HTMLSelectElement,
        groups: () =>
          find(({ tag }) => tag === 'summary').map((item) => collectText(item)),
      };
    };

    const first = render();
    expect(first.select.value).toBe('none');
    expect(first.groups()).toEqual([]);
    first.select.value = 'country';
    first.select.onchange!(new Event('change'));
    expect(first.groups()).toEqual(['DE', 'FR']);

    const again = render();
    expect(again.select.value).toBe('country');
    expect(again.groups()).toEqual(['DE', 'FR']);
  });
});
