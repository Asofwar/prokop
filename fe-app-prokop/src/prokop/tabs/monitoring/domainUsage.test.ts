import { it, expect } from 'vitest';
import { DomainUsage } from './domainUsage';
it('tracks only deltas per flow and retains closed hosts on shared IPs', () => {
  const d = new DomainUsage();
  const flow = (
    id: string,
    host: string,
    download: number,
    sourceIP = 'a',
    start = '1',
  ) => ({
    id,
    start,
    metadata: { sourceIP, host, destinationIP: '1.1.1.1' },
    download,
    upload: 4,
    chains: ['direct'],
  });
  d.start('a', [flow('1', 'a.org', 8)], 0);
  const list = [
    flow('1', 'a.org', 10),
    flow('2', 'b.org', 9),
    flow('3', '', 1),
    flow('4', 'other', 4, 'b'),
  ];
  d.observe(list, 1);
  d.observe([], 2);
  d.observe(list, 3);
  d.observe([flow('1', 'a.org', 5, 'a', '2')], 4);
  d.observe([flow('5', 'late', 2)], 300000);
  expect(
    [...d.rows.values()].map((r) => [r.host, r.rx, r.tx, r.flows]),
  ).toEqual([
    ['a.org', 7, 4, 2],
    ['b.org', 9, 4, 1],
    ['', 1, 4, 1],
  ]);
  d.clear();
  expect(d.rows.size).toBe(0);
});
it('bounds memory', () => {
  const d = new DomainUsage();
  d.start('a', [], 0);
  d.observe(
    Array.from({ length: 150 }, (_, i) => ({
      id: String(i),
      metadata: { sourceIP: 'a', host: String(i) },
    })),
    1,
  );
  expect(d.rows.size).toBe(128);
  expect(d.full).toBe(true);
});
