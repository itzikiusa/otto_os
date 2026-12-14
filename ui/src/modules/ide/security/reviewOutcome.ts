import type { ReviewOutcome } from '../../../lib/api/types';

const labels: Record<ReviewOutcome, string> = {
  confirmed: 'Confirmed', deferred: 'Deferred', accepted_risk: 'Accepted risk', duplicate: 'Duplicate', open: 'Open',
};

export function outcomeLabel(outcome?: ReviewOutcome | null) {
  return outcome && Object.hasOwn(labels, outcome) ? labels[outcome] : '';
}

// Use the recorded disposition before suggesting an action on a closed row.
// A still-open confirmation keeps its fix guidance in the summary.
export function reviewDisposition(
  linked: boolean, incorrect: boolean, dismissed: boolean, outcome?: ReviewOutcome | null,
): string {
  if (linked) return 'In progress';
  if (incorrect) return 'False positive';
  return dismissed ? outcomeLabel(outcome) || 'Not relevant' : '';
}
