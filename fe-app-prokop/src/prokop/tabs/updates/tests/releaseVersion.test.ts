import { describe, expect, it } from 'vitest';
import { isProkopRelease } from '../releaseVersion';

describe('Prokop 3.x release picker', () => {
  it.each([
    '3.0.0',
    '3.2.17',
    '3.0.0-dev.10',
    '3.0.0-rc.1',
    '3.0.0-rc.4294967295',
  ])('allows %s', (tag) => {
    expect(isProkopRelease(tag)).toBe(true);
  });
  it.each([
    '1.0.31',
    '2.37.0',
    '4.0.0',
    '3.0.0-rc.0',
    '3.0.0-rc.01',
    '3.0.0-rc.4294967296',
    '3.0.0-rc1',
    '3.0.0-rc.1dev',
    '3.0.0-dev.0',
    '3.0.0-dev.01',
    '3.0.0-dev.4294967296',
    '3.01.2',
    '3.0.0/..',
    null,
  ])('rejects %s', (tag) => {
    expect(isProkopRelease(tag)).toBe(false);
  });
});
