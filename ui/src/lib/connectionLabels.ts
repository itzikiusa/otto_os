// Present existing names unchanged unless they collide. Callers supply only
// visible scope (region, environment, workspace), never account config.
// The full immutable ID still drives selection, permissions and persistence.
export function connectionLabels<T extends { id: string; name: string }>(
  rows: readonly T[], scope: (row: T) => string | null | undefined,
  position: 'prefix' | 'suffix' = 'prefix',
): Map<string, string> {
  const groups = new Map<string, T[]>();
  const labels = new Map<string, string>();
  const keyOf = (value: string) => value.trim().toLowerCase();
  for (const row of rows) {
    const key = keyOf(row.name);
    const group = groups.get(key);
    if (group) group.push(row);
    else groups.set(key, [row]);
    labels.set(row.id, row.name);
  }
  for (const group of groups.values()) {
    if (group.length < 2) continue;
    const seen = new Set<string>(), shared = new Set<string>();
    const scopes = group.map(row => scope(row)?.trim() ?? '');
    for (const value of scopes) {
      const key = keyOf(value);
      if (seen.has(key)) shared.add(key);
      seen.add(key);
    }
    // Prefer a compact discriminator. Matching suffixes need the full ID.
    const compact = new Set(group.map(row => row.id.slice(-6))).size === group.length;
    group.forEach(({ id, name }, i) => {
      const value = scopes[i];
      const tag = !value || shared.has(keyOf(value)) ? (compact ? id.slice(-6) : id) : '';
      const parts = position === 'suffix' ? [name, value, tag] : [value, tag, name];
      labels.set(id, parts.filter(Boolean).join(' · '));
    });
  }
  return labels;
}
