// Pure Kubernetes label selector matcher shared by the k8s store (`label:`
// table filter) and kubernetes module helpers.

/** Match a pod/resource's `labels` map against a Kubernetes label selector
 *  string (equality `k=v` / `k==v`, inequality `k!=v`, set-based
 *  `k in (a,b)` / `k notin (a,b)`, existence `k` / `!k`). */
export function matchesLabelSelector(labels: Record<string, string> | undefined, selector: string): boolean {
  const s = selector.trim();
  if (!s) return true;
  const map = labels ?? {};
  const clauses: string[] = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < s.length; i++) {
    const ch = s[i];
    if (ch === '(') depth++;
    else if (ch === ')' && depth > 0) depth--;
    else if (ch === ',' && depth === 0) {
      clauses.push(s.slice(start, i).trim());
      start = i + 1;
    }
  }
  clauses.push(s.slice(start).trim());

  for (const raw of clauses) {
    if (!raw) continue;
    const inMatch = /^([^\s(!=]+)\s+(in|notin)\s*\(([^)]*)\)$/.exec(raw);
    if (inMatch) {
      const [, key, op, inner] = inMatch;
      const vals = inner.split(',').map((v) => v.trim()).filter(Boolean);
      const present = Object.hasOwn(map, key) && vals.includes(map[key]);
      if (op === 'in' ? !present : present) return false;
      continue;
    }
    const neq = raw.indexOf('!=');
    if (neq > 0) {
      const key = raw.slice(0, neq).trim();
      const val = raw.slice(neq + 2).trim();
      if (Object.hasOwn(map, key) && map[key] === val) return false;
      continue;
    }
    const eq = raw.indexOf('=');
    if (eq > 0) {
      const key = raw.slice(0, eq).trim();
      const val = raw.slice(raw[eq + 1] === '=' ? eq + 2 : eq + 1).trim();
      if (!Object.hasOwn(map, key) || map[key] !== val) return false;
      continue;
    }
    if (raw.startsWith('!')) {
      const key = raw.slice(1).trim();
      if (key && Object.hasOwn(map, key)) return false;
      continue;
    }
    if (!Object.hasOwn(map, raw)) return false;
  }
  return true;
}
