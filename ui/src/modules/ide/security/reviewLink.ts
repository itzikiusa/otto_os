import { api } from '../../../lib/api/client';
import type { ReviewHistory } from '../../../lib/api/types';
import { auth } from '../../../lib/stores/auth.svelte';
import { ws } from '../../../lib/stores/workspace.svelte';
import { readReceipt, receiptKey } from './pendingReviewLink';

export function pendingNumber(review: { projectId: string; scanId: string } | undefined, fingerprint: string) {
  return readReceipt(receiptKey(auth.me?.id, ws.currentId, review?.projectId, review?.scanId, fingerprint))?.number;
}

// The first POST may have succeeded even though its response never arrived.
// Re-read before retrying and never replace a different user's decision.
export async function linkReview(
  base: string, scan_id: string, fingerprint: string, repo_id: string, number: number,
  reconcile: boolean, currentReport: () => boolean, refresh: () => Promise<void>,
) {
  const owner = auth.me?.id;
  const workspace = ws.currentId;
  const decision = { state: 'in_progress', repo_id, number } as const;
  if (reconcile) {
    const path = base + '/scans/' + encodeURIComponent(scan_id) + '/review-history?fingerprint=' + encodeURIComponent(fingerprint);
    const { current } = await api.get<ReviewHistory>(path);
    if (owner !== auth.me?.id || workspace !== ws.currentId || !currentReport())
      throw new Error('Return to the original report to finish linking.');
    if (current) {
      await refresh();
      if (current.state === 'in_progress' && current.repo_id === repo_id && current.number === number) return;
      throw new Error('Another review was saved. Check Review history before changing it.');
    }
  }
  if (!currentReport()) throw new Error('Reopen the report to finish linking.');
  await api.post(base + '/manage', { action: 'review_finding', scan_id, fingerprint, decision });
  if (currentReport()) await refresh();
}
