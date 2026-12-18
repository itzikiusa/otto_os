import { safeJsonParse } from '../../../lib/safeJson.ts';
import { sha256Hex } from '../../../lib/sha256';

export interface ReviewTrail {
  issue?: { accountId: string; key: string };
  build?: { controllerId: string; job: string; number: number };
}

// One occurrence per sessionStorage key, retained across reloads for this tab's
// page session. Only unsaved references live in memory and disappear on reload.
// No localStorage, remote writes, draft content or cached provider responses.
const unsaved = new Map<string, ReviewTrail>();

function id(value: unknown): value is string {
  return typeof value === 'string' && /^[A-Za-z0-9_-]{1,128}$/.test(value);
}

function scope(owner?: string, workspace?: string | null, followUpId?: string) {
  if (!id(owner) || !id(workspace) || typeof followUpId !== 'string' || !/^[a-f0-9]{64}$/.test(followUpId)) return;
  return 'otto.reviewTrail.v1.' + sha256Hex(JSON.stringify([owner, workspace, followUpId]));
}

function jobName(job: unknown): job is string {
  return typeof job === 'string' && job.length <= 512 && job.split('/').every(part =>
    part.trim() !== '' && part !== '.' && part !== '..' && /^[\p{L}\p{N}\p{M} _.()+%-]+$/u.test(part));
}

// Project both persisted and incoming values onto the allowed fields. An
// object supplied by a caller may carry additional fields at runtime.
function references(value: unknown): ReviewTrail | undefined {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return;
  const { issue, build } = value as ReviewTrail;
  const trail: ReviewTrail = {};
  if (issue !== undefined) {
    if (!id(issue?.accountId) || typeof issue.key !== 'string' || issue.key.length > 128
      || !/^[A-Z][A-Z0-9_]*-[1-9]\d*$/.test(issue.key)) return;
    trail.issue = { accountId: issue.accountId, key: issue.key };
  }
  if (build !== undefined) {
    if (!id(build?.controllerId) || !jobName(build.job) || !Number.isSafeInteger(build.number) || build.number < 1) return;
    trail.build = { controllerId: build.controllerId, job: build.job, number: build.number };
  }
  return trail.issue || trail.build ? trail : undefined;
}

function stored(key: string): ReviewTrail {
  const raw = sessionStorage.getItem(key);
  if (!raw || raw.length > 4096) return {};
  try { return references(safeJsonParse<unknown>(raw, null)) ?? {}; }
  catch { return {}; }
}

export function readTrail(owner: string | undefined, workspace: string | null | undefined, followUpId: string | undefined): ReviewTrail {
  const key = scope(owner, workspace, followUpId);
  if (!key) return {};
  const pending = references(unsaved.get(key));
  try { return { ...stored(key), ...pending }; }
  catch { return pending ?? {}; }
}

// A successful return means the merged trail was written to sessionStorage.
// If reads are blocked, keep the patch until we can merge without overwriting
// an unseen reference. A later successful save flushes both references.
export function saveTrail(
  owner: string | undefined, workspace: string | null | undefined, followUpId: string | undefined, patch: Partial<ReviewTrail>,
): boolean {
  const key = scope(owner, workspace, followUpId);
  const clean = references(patch);
  if (!key || !clean) return false;
  const pending = { ...unsaved.get(key), ...clean };
  try {
    const merged = { ...stored(key), ...pending };
    sessionStorage.setItem(key, JSON.stringify(merged));
    unsaved.delete(key);
    return true;
  } catch {
    unsaved.set(key, pending);
    return false;
  }
}
