// Governed MCP server edit → the per-key secret PATCH (EC-01). The textarea
// carries only keys to add or rotate; stored keys the person marked for
// removal go in `remove_*`. Untouched stored secrets are never sent, so the
// daemon keeps them.

export interface SecretPatch {
  set?: Record<string, string>;
  remove?: string[];
}

export function secretPatch(typed: Record<string, string>, stored: string[], removed: Iterable<string>): SecretPatch {
  const out: SecretPatch = {};
  const set = Object.fromEntries(Object.entries(typed).filter(([k, v]) => k !== '' && v !== ''));
  if (Object.keys(set).length) out.set = set;
  const remove = [...new Set(removed)].filter((k) => stored.includes(k) && !(k in set)).sort();
  if (remove.length) out.remove = remove;
  return out;
}
