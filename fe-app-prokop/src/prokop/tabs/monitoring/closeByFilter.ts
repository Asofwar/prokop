// Monitoring > Connections: "Close by filter" closes only the active
// connections that the current filters show, one Clash API call per id (the
// same close_connection call as the row button), so a failed id never turns
// into "close everything".

// Parallel close_connection calls: each one is a separate rpc exec on the
// router, so the batch stays small.
export const CLOSE_BY_FILTER_CONCURRENCY = 4;

export interface CloseByIdsResult {
  closed: string[];
  failed: string[];
}

// Ids of the visible connections that are still active, in display order,
// without duplicates. Closed connections (the Closed tab, follow mode) are
// left out: there is nothing to close.
export function activeMatchIds(
  visibleIds: Iterable<string>,
  isActive: (id: string) => boolean,
): string[] {
  const ids: string[] = [];
  const seen = new Set<string>();
  for (const id of visibleIds) {
    if (!id || seen.has(id) || !isActive(id)) continue;
    seen.add(id);
    ids.push(id);
  }
  return ids;
}

// Closes every id with closeOne. A rejected or false result counts as a
// failure of that id only; the rest are still closed.
export async function closeConnectionsByIds(
  ids: readonly string[],
  closeOne: (id: string) => Promise<boolean>,
  concurrency = CLOSE_BY_FILTER_CONCURRENCY,
): Promise<CloseByIdsResult> {
  const outcome = new Map<string, boolean>();
  let next = 0;
  const worker = async () => {
    while (next < ids.length) {
      const id = ids[next++];
      let ok = false;
      try {
        ok = (await closeOne(id)) === true;
      } catch {
        ok = false;
      }
      outcome.set(id, ok);
    }
  };
  const workers = Math.max(
    1,
    Math.min(Math.floor(concurrency) || 1, ids.length),
  );
  await Promise.all(Array.from({ length: workers }, () => worker()));

  const result: CloseByIdsResult = { closed: [], failed: [] };
  for (const id of ids) {
    (outcome.get(id) ? result.closed : result.failed).push(id);
  }
  return result;
}

export type CloseByFilterToast =
  | { kind: 'success'; closed: number }
  | { kind: 'partial'; closed: number; failed: number; total: number }
  | { kind: 'error'; total: number };

export function closeByFilterToast(
  result: CloseByIdsResult,
): CloseByFilterToast {
  const closed = result.closed.length;
  const failed = result.failed.length;
  if (!failed) return { kind: 'success', closed };
  if (!closed) return { kind: 'error', total: failed };
  return { kind: 'partial', closed, failed, total: closed + failed };
}
