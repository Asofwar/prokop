// Old dashboard caches used snake_case. Only accept an index alone
// when there is no ambiguity about which subscription owns the data.
type Source = {
  sourceIndex?: number;
  sourceSection?: string;
  source_index?: number;
  source_section?: string;
};

export function subscriptionSource(
  section: string,
  count: number,
  record: Source,
): number | undefined {
  const index = record.sourceIndex ?? record.source_index;
  const id = record.sourceSection || record.source_section;
  const numbered = typeof index === 'number';
  if (numbered && (!Number.isInteger(index) || index < 1 || index > count))
    return undefined;
  if (!id) return count <= 1 ? 1 : undefined;

  const prefix = `${section}-subscription-`;
  if (typeof id !== 'string' || !id.startsWith(prefix)) return undefined;
  const positional = Number(id.slice(prefix.length));
  if (
    !Number.isInteger(positional) ||
    positional < 1 ||
    positional > count ||
    (numbered && positional !== index)
  )
    return undefined;
  return positional;
}
