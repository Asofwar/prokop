import { describe, expect, it } from 'vitest';
import { subscriptionSource } from '../subscriptionSource';

describe('subscriptionSource', () => {
  it('accepts both metadata spellings without combining inconsistent ids', () => {
    expect(
      subscriptionSource('main', 2, {
        source_index: 2,
        source_section: 'main-subscription-2',
      }),
    ).toBe(2);
    expect(
      subscriptionSource('main', 2, { sourceSection: 'main-subscription-2' }),
    ).toBe(2);
    expect(
      subscriptionSource('main', 2, {
        sourceIndex: 2,
        source_index: 1,
        sourceSection: 'main-subscription-2',
        source_section: 'old-subscription-1',
      }),
    ).toBe(2);
    expect(
      subscriptionSource('main', 2, {
        sourceIndex: 2,
        source_section: 'main-subscription-1',
      }),
    ).toBeUndefined();
  });

  it('keeps the single-source fallback and hides stale or ambiguous metadata', () => {
    expect(subscriptionSource('main', 1, {})).toBe(1);
    expect(subscriptionSource('main', 1, { source_index: 1 })).toBe(1);
    expect(subscriptionSource('main', 2, {})).toBeUndefined();
    expect(subscriptionSource('main', 2, { source_index: 1 })).toBeUndefined();
    expect(
      subscriptionSource('main', 2, { source_section: 'other-subscription-1' }),
    ).toBeUndefined();
    expect(
      subscriptionSource('main', 2, { source_section: 'main-subscription-3' }),
    ).toBeUndefined();
    expect(subscriptionSource('main', 1, { sourceIndex: 0 })).toBeUndefined();
  });
});
