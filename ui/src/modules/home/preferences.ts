import { lsGet, lsSet } from '../../lib/storage.ts';
import { safeJsonParseObject } from '../../lib/safeJson.ts';
import type { Repo } from '../../lib/api/types';

export const outcomesObserved = ['Succeeded', 'Failed', 'Partially succeeded', 'No change', 'Rolled back'];

export function readObservations(scope: string) {
  const raw = safeJsonParseObject<Record<string, string>>(lsGet('otto.home.observed.' + scope), {});
  return Object.fromEntries(Object.entries(raw).filter(([, v]) => outcomesObserved.includes(v)));
}

export function saveObservation(scope: string, id: string, value: string, retained: string[]) {
  if (!scope || !retained.includes(id) || value && !outcomesObserved.includes(value)) return false;
  const labels = readObservations(scope);
  const next = Object.fromEntries(retained.filter(k => k !== id && labels[k]).map(k => [k, labels[k]]));
  if (value) next[id] = value;
  const key = 'otto.home.observed.' + scope;
  const raw = JSON.stringify(next);
  lsSet(key, raw);
  return lsGet(key) === raw;
}

export function repoFor(path: string, repos: Repo[]) {
  return repos.filter(r => r.path && (path === r.path || path.startsWith(r.path + '/')))
    .sort((a, b) => b.path.length - a.path.length)[0];
}

export function tomorrow(now: number) {
  const local = new Date(now);
  local.setHours(24, 0, 0, 0);
  return local.getTime();
}
