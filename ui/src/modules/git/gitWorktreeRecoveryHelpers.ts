// Multi-repo batch rehearsal validation & apply interpretation helpers (OT-13.02).
// Re-exported from `gitWorktreeRecoveryInsights.ts`.

import { plural } from '../../lib/plural.ts';

export type MultiRepoBatchStrategy = 'fast_forward' | 'merge' | 'rebase';

export interface MultiRepoBatchDraftItem {
  repo_id: string;
  label: string;
  selected: boolean;
  branch: string;
  expected_base_sha: string;
  target_ref_or_sha: string;
  strategy: MultiRepoBatchStrategy;
}

export interface IncompleteBatchRow {
  repo_id: string;
  label: string;
  missingFields: string[];
}

export interface MultiRepoBatchValidation {
  ok: boolean;
  selectedItems: MultiRepoBatchDraftItem[];
  incompleteRows: IncompleteBatchRow[];
  error: string | null;
}

/** Validate ALL checked repositories before rehearsal. Never silently drops a
 *  checked row whose pinned base SHA, branch, or target ref is blank (OT-13.02). */
export function validateMultiRepoBatchItems(
  items: readonly MultiRepoBatchDraftItem[],
): MultiRepoBatchValidation {
  const selectedItems = items.filter((item) => item.selected);
  if (selectedItems.length === 0) {
    return {
      ok: false,
      selectedItems: [],
      incompleteRows: [],
      error: 'Select at least one repository to rehearse.',
    };
  }

  const incompleteRows: IncompleteBatchRow[] = [];
  for (const item of selectedItems) {
    const missingFields: string[] = [];
    if (!item.branch.trim()) missingFields.push('branch');
    if (!item.expected_base_sha.trim()) missingFields.push('pinned base SHA');
    if (!item.target_ref_or_sha.trim()) missingFields.push('target ref');
    if (missingFields.length > 0) {
      incompleteRows.push({
        repo_id: item.repo_id,
        label: item.label || item.repo_id,
        missingFields,
      });
    }
  }

  if (incompleteRows.length > 0) {
    const detail = incompleteRows
      .map((r) => `${r.label} (${r.missingFields.join(', ')})`)
      .join('; ');
    return {
      ok: false,
      selectedItems,
      incompleteRows,
      error: `Cannot rehearse: incomplete checked ${incompleteRows.length === 1 ? 'repository' : 'repositories'} — ${detail}. Fill in all fields or uncheck incomplete rows.`,
    };
  }

  return { ok: true, selectedItems, incompleteRows: [], error: null };
}

/** Fingerprint the current batch selection and inputs so any edit after
 *  rehearsal immediately invalidates a stale report (OT-13.02). */
export function computeMultiRepoBatchFingerprint(
  items: readonly MultiRepoBatchDraftItem[],
): string {
  return items
    .filter((i) => i.selected)
    .map((i) =>
      [
        i.repo_id,
        i.branch.trim(),
        i.expected_base_sha.trim(),
        i.target_ref_or_sha.trim(),
        i.strategy,
      ].join('\0'),
    )
    .join('\n');
}

export interface MultiRepoAppliedRepoOutcome {
  kind: 'updated' | 'already_up_to_date' | 'skipped' | 'failed';
  before_sha?: string;
  after_sha?: string;
  sha?: string;
  reason?: string;
  error?: string;
}

export interface MultiRepoApplyEntryResp {
  label: string;
  repo_path: string;
  branch: string;
  strategy: MultiRepoBatchStrategy;
  outcome: MultiRepoAppliedRepoOutcome;
}

export interface MultiRepoApplyReportResp {
  entries: MultiRepoApplyEntryResp[];
  applied_count: number;
  already_up_to_date_count: number;
  skipped_count: number;
  failed_count: number;
  all_succeeded: boolean;
}

export interface MultiRepoApplyInterpretation {
  ok: boolean;
  partial: boolean;
  toastTone: 'success' | 'warn' | 'error';
  headline: string;
  summary: string;
  shouldClearRehearsal: boolean;
}

/** Interpret the real `MultiRepoApplyReport` returned by `/git/multi-repo/apply`
 *  so failed or partial outcomes are NEVER misreported as success (OT-13.02). */
export function interpretMultiRepoApplyReport(
  report: MultiRepoApplyReportResp,
): MultiRepoApplyInterpretation {
  const parts: string[] = [];
  if (report.applied_count > 0) parts.push(`${report.applied_count} updated`);
  if (report.already_up_to_date_count > 0) parts.push(`${report.already_up_to_date_count} up to date`);
  if (report.skipped_count > 0) parts.push(`${report.skipped_count} skipped`);
  if (report.failed_count > 0) parts.push(`${report.failed_count} failed`);
  const countsText = parts.length > 0 ? parts.join(', ') : `${report.entries.length} checked`;

  if (report.all_succeeded && report.failed_count === 0) {
    return {
      ok: true,
      partial: false,
      toastTone: 'success',
      headline: 'Multi-repo update applied',
      summary: `Applied across ${plural(report.entries.length, 'repository', 'repositories')}: ${countsText}.`,
      shouldClearRehearsal: true,
    };
  }

  const failedLabels = report.entries
    .filter((e) => e.outcome.kind === 'failed')
    .map((e) => `${e.label}: ${e.outcome.error ?? 'failed'}`);
  const skippedLabels = report.entries
    .filter((e) => e.outcome.kind === 'skipped')
    .map((e) => `${e.label}: ${e.outcome.reason ?? 'skipped'}`);
  const detailItems = [...failedLabels, ...skippedLabels];
  const detailSuffix = detailItems.length > 0 ? ` — ${detailItems.join('; ')}` : '';
  const partial = report.applied_count > 0 || report.already_up_to_date_count > 0;

  if (report.failed_count > 0) {
    return {
      ok: false,
      partial,
      toastTone: 'error',
      headline: partial ? 'Multi-repo update partially failed' : 'Multi-repo update failed',
      summary: `${countsText}${detailSuffix}`,
      shouldClearRehearsal: false,
    };
  }

  return {
    ok: false,
    partial,
    toastTone: 'warn',
    headline: 'Multi-repo update incomplete',
    summary: `${countsText}${detailSuffix}`,
    shouldClearRehearsal: false,
  };
}
