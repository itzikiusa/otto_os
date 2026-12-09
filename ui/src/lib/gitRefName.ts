// One check for every branch / tag name prompt (G-192): git's own
// `check-ref-format` rules, plus the two clashes git reports badly — names
// that differ only in letter case (one file on macOS / Windows) and a name
// that is also a folder of other branches. Mirrored against git in
// ui/unit/gitRefName.test.ts.

/** Why `name` can't be a branch (or tag), or null when it can. `existing`: the names already taken. */
export function refNameProblem(name: string, existing: Iterable<string> = []): string | null {
  const n = name.trim();
  if (!n) return 'Enter a name.';
  if (/\s/.test(n)) return `Spaces aren’t allowed — try ${n.replace(/\s+/g, '-')}`;
  // eslint-disable-next-line no-control-regex
  if (/[\x00-\x1f\x7f~^:?*[\\]/.test(n)) return 'Names can’t contain ~ ^ : ? * [ \\ or control characters.';
  if (n === '@' || n.includes('@{')) return 'Names can’t be “@” or contain “@{”.';
  if (n.startsWith('-')) return 'Names can’t start with “-”.';
  if (n.includes('..')) return 'Names can’t contain “..”.';
  if (n.startsWith('/') || n.endsWith('/') || n.includes('//')) return 'Names can’t start or end with “/” or contain “//”.';
  if (n.endsWith('.')) return 'Names can’t end with “.”.';
  if (n.split('/').some((p) => p.startsWith('.') || p.endsWith('.lock'))) return 'No part of a name can start with “.” or end with “.lock”.';
  const lower = n.toLowerCase();
  for (const other of existing) {
    if (other === n) return `“${n}” already exists.`;
    const o = other.toLowerCase();
    if (o === lower) return `Too close to “${other}”: names that differ only in letter case clash on macOS and Windows.`;
    if (o.startsWith(`${lower}/`) || lower.startsWith(`${o}/`)) return `Clashes with “${other}”: a name can’t be both a branch and a folder of branches.`;
  }
  return null;
}
