import { auth } from '../../lib/stores/auth.svelte';
import { approvalFeed } from '../../lib/stores/approvalFeed.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { lsGet, lsSet, lsRemove } from '../../lib/storage';
import { safeJsonParseArray } from '../../lib/safeJson';
import type { JenkinsController, JenkinsPin } from '../../lib/api/types';

export interface BuildWatch {
  id: string;
  controller: string;
  pin: string;
  number: number;
  end: number;
}
export function matchPin(watch: BuildWatch, pins: JenkinsPin[]) {
  const matches = pins.filter(pin => pin.controller_id === watch.controller && pin.created_at === watch.pin);
  return matches.length === 1 ? matches[0] : undefined;
}
export async function pinned(workspace: string) {
  const { jenkinsApi } = await import('../../lib/api/jenkins');
  const [controllers, pins] = await Promise.all([jenkinsApi.listControllers(), jenkinsApi.pins()]);
  const allowed = new Set(controllers.filter((c: JenkinsController) => !c.workspace_id || c.workspace_id === workspace).map(c => c.id));
  return pins.filter(p => allowed.has(p.controller_id));
}

// Persist opaque pin identity only. A re-pinned job with the same name is
// a different destination and must never wake a request for this build.
export function buildScope() {
  return auth.can('ci', 'view') && ws.currentId && approvalFeed.user
    ? 'otto.home.build.v1.' + JSON.stringify([approvalFeed.user, ws.currentId]) : '';
}
let revision = $state(0);
export function watches() {
  void revision;
  const key = buildScope();
  if (!key) return [];
  return safeJsonParseArray<BuildWatch>(lsGet(key) ?? '', []).filter(w => w && typeof w.id === 'string' &&
    typeof w.controller === 'string' && typeof w.pin === 'string' && Number.isSafeInteger(w.number) &&
    approvalFeed.until(w.id) === w.end && w.end > Date.now());
}
export function watchBuild(id: string, pin: JenkinsPin, expires?: string | null) {
  const scope = buildScope();
  if (!scope || !pin.last_build?.building) return false;
  const end = Math.min(Date.now() + 86400_000, Date.parse(expires ?? '') || Infinity);
  if (end <= Date.now()) return false;
  const next = watches().filter(w => w.id !== id);
  next.push({ id, controller: pin.controller_id, pin: pin.created_at, number: pin.last_build.number, end });
  const raw = JSON.stringify(next);
  const prior = lsGet(scope);
  lsSet(scope, raw);
  revision++;
  if (lsGet(scope) !== raw) return false;
  if (approvalFeed.setLater(id, true, end)) return true;
  if (prior === null) lsRemove(scope);
  else lsSet(scope, prior);
  return false;
}

// Never clear a newer snooze if a previous build response arrives late.
export function reconcileBuild(watch: BuildWatch, owner: string,
  detail?: { number: number; building: boolean; result?: string | null }) {
  if (!detail || detail.number !== watch.number) return false;
  if (detail.building || owner !== buildScope() || approvalFeed.until(watch.id) !== watch.end) return true;
  return !!detail.result && approvalFeed.setLater(watch.id, false);
}
