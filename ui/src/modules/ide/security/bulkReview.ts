import { confirmer } from '../../../lib/confirm.svelte';
import { toasts } from '../../../lib/toast.svelte';
import type { SecurityManageAction } from '../../../lib/api/types';

export function countOutside(selected: ReadonlySet<string>, displayed: ReadonlySet<string>) {
  let hidden = 0;
  for (const id of selected) if (!displayed.has(id)) hidden++;
  return hidden;
}

// Match the full filtered report. A later page is still in scope, a row that
// disappeared on refresh or has since been reviewed is not.
export function pruneSelection(selected: Set<string>, matching: ReadonlySet<string>) {
  for (const id of selected) if (!matching.has(id)) selected.delete(id);
}

// Each dialog starts unchecked. An ordinary dismissal makes no claim about
// whether the reported match was correct.
export async function promptSuppression(batch?: { count: number; project: string; hidden: number }) {
  const many = batch && batch.count > 1;
  const checkbox = { label: many ? 'Mark all as false positives' : 'Mark as a false positive', checked: false };
  const items = batch ? `${batch.count} ${many ? 'findings' : 'finding'}` : 'finding';
  const warning = batch?.hidden ? `${batch.hidden} selected outside the displayed groups. ` : '';
  const message = batch ? `${warning}Why suppress ${items} in ${batch.project}?` : 'Why should this finding be suppressed?';
  const reason = await confirmer.promptText(message, {
    title: `Suppress ${items}`, confirmLabel: 'Suppress', checkbox,
    validate: (value) => value.trim() && new TextEncoder().encode(value).length <= 800 ? null : 'Enter a reason of 1–800 bytes.',
  });
  if (reason === null) return null;
  return checkbox.checked ? { reason, false_positive: true as const } : { reason };
}

export async function bulkReview(input: {
  selectedFingerprints: Set<string>;
  matchingIds: () => ReadonlySet<string>;
  hiddenCount: number;
  projectName: string;
  reportId: string;
  suppressions: Record<string, string>;
  stillCurrent: () => boolean;
  action: (run: () => Promise<void>) => Promise<void>;
  manage: (command: SecurityManageAction) => Promise<unknown>;
  refresh: () => Promise<boolean | void>;
}) {
  const { selectedFingerprints, hiddenCount, projectName, reportId, suppressions, stillCurrent, action, manage, refresh } = input;
  const original = [...selectedFingerprints];
  const targets = original.filter((fp) => !suppressions[fp]);
  if (targets.length === 0) { selectedFingerprints.clear(); return; }
  // Never submit a different batch from the one confirmed. The same report
  // can refresh or lose a selection while the reason prompt is open.
  function stillEligible() {
    if (!stillCurrent()) return false;
    const matching = input.matchingIds();
    if (targets.every(id => selectedFingerprints.has(id) && matching.has(id))) return true;
    pruneSelection(selectedFingerprints, matching);
    toasts.warn('Selection changed', 'Nothing was suppressed. Check the remaining selection and try again.');
    return false;
  }
  if (!stillEligible()) return;
  const plural = targets.length === 1 ? 'finding' : 'findings';
  const review = await promptSuppression({ count: targets.length, project: projectName, hidden: hiddenCount });
  if (!review || !stillEligible()) return;
  await action(async () => {
    if (!stillEligible()) return;
    try {
      await manage({ action: 'dismiss_findings', scan_id: reportId, fingerprints: targets, ...review });
    } catch (cause) {
      if (!stillCurrent()) return;
      const status = cause && typeof cause === 'object' && 'status' in cause ? cause.status : null;
      const conflict = status === 409;
      // A transport failure can arrive after the commit. Reload once and
      // reconcile the selection. Never replay a write on the user's behalf.
      if (!conflict && !(cause instanceof TypeError || status === 0 || (typeof status === 'number' && status >= 500))) throw cause;
      if (await refresh() === false || !stillCurrent()) return;
      pruneSelection(selectedFingerprints, input.matchingIds());
      const remaining = targets.filter(id => selectedFingerprints.has(id)).length;
      const next = remaining ? `Check the ${remaining} remaining ${remaining === 1 ? 'selection' : 'selections'} before retrying.`
        : 'No items from this selection remain open in this view.';
      toasts.warn(conflict ? 'Review changed' : 'Reply lost', `Report refreshed. ${next}`);
      return;
    }
    if (!stillCurrent()) return;
    for (const id of original) selectedFingerprints.delete(id);
    if (await refresh() === false || !stillCurrent()) return;
    toasts.success(`Suppressed ${targets.length} ${plural}`);
  });
}
