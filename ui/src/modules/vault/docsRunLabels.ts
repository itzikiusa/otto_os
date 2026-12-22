// How a docs run's states read on the Docs agents page.
import type { VaultDocsRun } from '../../lib/api/types';
import type { BadgeTone } from '../../lib/status';

export function reviewStateLabel(r: VaultDocsRun): string {
  if (r.review.state === 'clean') return 'Review complete';
  if (r.review.state === 'exhausted') return 'Review limit reached';
  if (r.review.state === 'error') return 'Review failed';
  if (r.review.state === 'cancelled') return 'Review canceled';
  if (r.review.state === 'interrupted') return 'Review interrupted';
  if (r.review.state === 'pending') return 'Review queued';
  return `Review round ${Math.max(r.review.current_iteration, 1)} of ${r.review.max_iterations}`;
}

/** `needs_review` → “Needs review”: raw enum values never reach the screen. */
export const displayState = (state: string): string => {
  const t = state.replaceAll('_', ' ');
  return t.charAt(0).toUpperCase() + t.slice(1);
};

/** Run / agent / review state → the shared Badge tone. */
export function stTone(state: string): BadgeTone {
  if (state === 'running' || state === 'summarizing' || state === 'reviewing' || state === 'revising') return 'accent';
  if (state === 'done' || state === 'clean' || state === 'revised') return 'ok';
  if (state === 'done_with_findings' || state === 'exhausted') return 'warn';
  if (state === 'error') return 'bad';
  return 'neutral';
}
