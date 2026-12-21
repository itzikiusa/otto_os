import type { AthenaExecution } from '../../lib/api/types';
import { safeJsonParseArray } from '../../lib/safeJson.ts';

export interface SavedSql {
  name: string;
  revision: number;
  sql: string;
  runs: { id: string; bytes: number }[];
}

export function savedScope(viewer: string, account: string, region: string, group: string) {
  return 'otto.aws.athena.saved.' + JSON.stringify([viewer, account, region, group]);
}

export function readSaved(raw: string | null): SavedSql[] {
  return safeJsonParseArray<SavedSql>(raw, []).filter(s =>
    s && typeof s.name === 'string' && Number.isSafeInteger(s.revision) && s.revision > 0
    && typeof s.sql === 'string' && Array.isArray(s.runs)
    && s.runs.every(r => r && typeof r.id === 'string' && Number.isFinite(r.bytes) && r.bytes >= 0));
}

// An exact match within a workgroup includes runs from before the save.
// Keep a bounded sample across refreshes, deduplicated by execution ID.
export function observeScans(saved: SavedSql[], rows: AthenaExecution[]): SavedSql[] {
  return saved.map(s => {
    const measured = rows.filter(r => r.query === s.sql && r.data_scanned_bytes != null &&
      ['SUCCEEDED','FAILED','CANCELLED'].includes(r.state));
    const byId = new Map(measured.map(r => [r.id, r.data_scanned_bytes!]));
    for (const run of s.runs) if (!byId.has(run.id)) byId.set(run.id, run.bytes);
    const runs = [...byId].slice(0, 200).map(([id, bytes]) => ({ id, bytes }));
    return { ...s, runs };
  });
}

export function saveRevision(saved: SavedSql[], name: string, sql: string): SavedSql[] {
  const previous = saved.filter(s => s.name === name);
  if (previous.some(s => s.sql === sql)) return saved;
  const revision = Math.max(0, ...previous.map(s => s.revision)) + 1;
  return [{ name, revision, sql, runs: [] }, ...saved];
}
