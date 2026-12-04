import { describe, expect, it } from 'vitest';

import {
  activeMatchIds,
  closeByFilterToast,
  closeConnectionsByIds,
} from '../closeByFilter';

describe('activeMatchIds', () => {
  it('keeps only active visible ids, in order, once', () => {
    const active = new Set(['a', 'b', 'd']);
    expect(
      activeMatchIds(['d', 'c', 'a', 'd', '', 'b'], (id) => active.has(id)),
    ).toEqual(['d', 'a', 'b']);
  });

  it('is empty when nothing visible is active', () => {
    expect(activeMatchIds(['x', 'y'], () => false)).toEqual([]);
    expect(activeMatchIds([], () => true)).toEqual([]);
  });
});

describe('closeConnectionsByIds', () => {
  it('closes only the given ids, each once', async () => {
    const calls: string[] = [];
    const result = await closeConnectionsByIds(['1', '2', '3'], async (id) => {
      calls.push(id);
      return true;
    });
    expect([...calls].sort()).toEqual(['1', '2', '3']);
    expect(result).toEqual({ closed: ['1', '2', '3'], failed: [] });
  });

  it('reports failed and throwing ids without stopping the rest', async () => {
    const result = await closeConnectionsByIds(
      ['ok-1', 'fail', 'throw', 'ok-2'],
      async (id) => {
        if (id === 'throw') throw new Error('rpc');
        return id !== 'fail';
      },
    );
    expect(result).toEqual({
      closed: ['ok-1', 'ok-2'],
      failed: ['fail', 'throw'],
    });
  });

  it('treats a non-true result as a failure', async () => {
    const result = await closeConnectionsByIds(['a'], async () =>
      Promise.resolve(undefined as unknown as boolean),
    );
    expect(result.failed).toEqual(['a']);
  });

  it('runs at most `concurrency` calls at once', async () => {
    let running = 0;
    let peak = 0;
    const ids = Array.from({ length: 10 }, (_, i) => String(i));
    await closeConnectionsByIds(
      ids,
      async () => {
        running++;
        peak = Math.max(peak, running);
        await new Promise((resolve) => setTimeout(resolve, 1));
        running--;
        return true;
      },
      3,
    );
    expect(peak).toBe(3);
  });

  it('does nothing for an empty selection', async () => {
    let called = false;
    const result = await closeConnectionsByIds([], async () => {
      called = true;
      return true;
    });
    expect(called).toBe(false);
    expect(result).toEqual({ closed: [], failed: [] });
  });
});

describe('closeByFilterToast', () => {
  it('names a full success, a partial result and a full failure', () => {
    expect(closeByFilterToast({ closed: ['a', 'b'], failed: [] })).toEqual({
      kind: 'success',
      closed: 2,
    });
    expect(closeByFilterToast({ closed: ['a'], failed: ['b', 'c'] })).toEqual({
      kind: 'partial',
      closed: 1,
      failed: 2,
      total: 3,
    });
    expect(closeByFilterToast({ closed: [], failed: ['a'] })).toEqual({
      kind: 'error',
      total: 1,
    });
  });
});
