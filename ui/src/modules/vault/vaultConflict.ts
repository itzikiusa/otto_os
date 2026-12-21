import { ApiError } from '../../lib/api/client';

/** How a vault 409 should be handled. The daemon uses 409 both for a REAL
 *  optimistic-concurrency conflict ("note changed on disk") and for transient
 *  back-pressure ("indexing is busy" / "index is refreshing; retry"). Showing
 *  the conflict banner for the latter pushed users to "reload", discarding
 *  their draft over a condition that clears in a second. */
export function vaultConflictKind(e: unknown): 'disk' | 'busy' | null {
  if (!(e instanceof ApiError) || e.status !== 409) return null;
  if (/changed on disk/i.test(e.message)) return 'disk';
  if (/busy|refreshing|retry/i.test(e.message)) return 'busy';
  return null;
}

export interface VaultConflictQueueItem {
  id: string;
  path: string;
  author: string;
  conflicting_sections: string[];
  merged_independent_sections: string[];
  resolved: boolean;
}

/** Human-readable summary of a queued bulk-edit conflict preserving both
 *  external editor and agent revisions. */
export function describeBulkConflict(item: VaultConflictQueueItem): string {
  const sections = item.conflicting_sections.length
    ? item.conflicting_sections.join(', ')
    : 'document';
  const suffix = item.merged_independent_sections.length
    ? ` (${item.merged_independent_sections.length} independent ${item.merged_independent_sections.length === 1 ? 'section' : 'sections'} ready to merge)`
    : '';
  return `${item.path}: conflict in ${sections} with ${item.author}${suffix}`;
}
