import { formatNumber } from '../../lib/intlCache.ts';
// Full-text index completeness — shared wording for the header chip, the
// search panel notice and the rebuild result. Pure: unit-tested in
// ui/unit/vaultSearchIndex.test.ts.
import type { VaultSearchIndexStatus } from '../../lib/api/types';

export type VaultSearchIndexStatusWithAge = VaultSearchIndexStatus & {
  serving_previous_complete?: boolean;
  active_index_at?: string;
  active_index_age_secs?: number;
  generation?: number;
};

const fmt = (n: number) => formatNumber(n);

/** Human-readable age for the previously built complete search index. */
export function formatIndexAge(ageSecs: number): string {
  const s = Math.max(0, Math.floor(ageSecs));
  if (s < 60) return `${s}s old`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m old`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h old`;
  const d = Math.floor(h / 24);
  return `${d}d old`;
}

/** 0–100, never NaN (an empty vault is complete). */
export function searchIndexPercent(ix: VaultSearchIndexStatusWithAge): number {
  if (ix.total <= 0) return 100;
  return Math.max(0, Math.min(100, Math.floor((ix.indexed / ix.total) * 100)));
}

/** Short chip label: "Search index 41%". */
export function searchIndexChip(ix: VaultSearchIndexStatusWithAge): string {
  return `Search index ${searchIndexPercent(ix)}%`;
}

/** The sentence a partial or blue/green rebuilding result must carry. */
export function searchIndexNotice(ix: VaultSearchIndexStatusWithAge): string {
  const verb = ix.state === 'pending' ? 'is waiting to rebuild' : 'is rebuilding';
  if (ix.serving_previous_complete) {
    const age =
      typeof ix.active_index_age_secs === 'number'
        ? ` (${formatIndexAge(ix.active_index_age_secs)})`
        : '';
    return `The search index ${verb}: ${fmt(ix.indexed)} of ${fmt(ix.total)} notes staged. Searches still use the previous complete index${age} until atomic replacement.`;
  }
  return `The search index ${verb}: ${fmt(ix.indexed)} of ${fmt(ix.total)} notes indexed. Results may be incomplete.`;
}

/** Toast body when a rebuild that this page watched has finished. */
export function searchIndexDone(total: number): string {
  return `${fmt(total)} ${total === 1 ? 'note' : 'notes'} indexed. Search results are complete again.`;
}
