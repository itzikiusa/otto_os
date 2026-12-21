// Compare positions in the two trees. A replacement at a position is a
// structural change, not evidence that two different scans share a relation.
type Node = {
  'Node Type'?: string;
  'Relation Name'?: string;
  'Plan Rows'?: number;
  'Actual Rows'?: number;
  'Actual Loops'?: number;
  Plans?: Node[];
};
export function comparePlans(estimated: unknown, observed: unknown) {
  const rows: { path: string; operation: string; changed: boolean; estimate?: number; actual?: number; error?: number; fanout?: number }[] = [];
  const root = (raw: unknown): Node | undefined => Array.isArray(raw) ? raw[0]?.Plan : undefined;
  function walk(a: Node | undefined, b: Node | undefined, path: string) {
    const label = (n?: Node) => n ? [n['Node Type'], n['Relation Name']].filter(Boolean).join(' ') : '—';
    const changed = label(a) !== label(b);
    const estimate = a?.['Plan Rows'];
    const actual = b?.['Actual Loops'] === 0 ? undefined : b?.['Actual Rows'];
    const outer = b?.Plans?.[0]?.['Actual Rows'];
    const join = /Join|Nested Loop/.test(b?.['Node Type'] ?? '');
    rows.push({
      path, changed, estimate, actual,
      operation: changed ? label(a) + ' → ' + label(b) : label(a),
      error: !changed && actual != null && estimate != null ? actual - estimate : undefined,
      fanout: join && outer && actual && actual > outer ? actual / outer : undefined,
    });
    for (let i = 0; i < Math.max(a?.Plans?.length ?? 0, b?.Plans?.length ?? 0); i++) {
      walk(a?.Plans?.[i], b?.Plans?.[i], path + '.' + (i + 1));
    }
  }
  walk(root(estimated), root(observed), '1');
  return rows;
}
