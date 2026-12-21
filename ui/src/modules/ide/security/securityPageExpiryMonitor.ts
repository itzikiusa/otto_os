// Clock-based exception expiry monitor for `IdeSecurityPage.svelte` (OT-18.06).
// Uses `pagePollWhileVisible` so periodic checks pause when hidden and never overlap.

import { pagePollWhileVisible } from '../../../lib/pagePoll.svelte';
import {
  createOwnerRoutedExpirySink,
  enqueueOwnerNotification,
  loadOwnershipConfig,
  loadTrackedExpiryScans,
  routeUnresolvedOwnership,
  startExpiryReminderMonitor,
  type ExpiryReminderMonitorHandle,
} from './reportQuality';

export function startSecurityExpiryMonitor(opts: {
  projectId: () => string;
  viewerIdentity: () => string | null;
  onWarn: (title: string, message: string) => void;
  isPageActive: () => boolean;
}): ExpiryReminderMonitorHandle {
  return startExpiryReminderMonitor({
    getScans: () => loadTrackedExpiryScans(opts.projectId()),
    getOwnership: (scan) => {
      const own = loadOwnershipConfig(opts.projectId());
      const routed = routeUnresolvedOwnership(scan, own.rules, own.repository_maintainer);
      const ownerByFingerprint = new Map<string, string>();
      for (const r of routed) {
        if (!r.routed_to_maintainer) ownerByFingerprint.set(r.trace.finding_fingerprint, r.assigned_owner);
      }
      return { ownerByFingerprint, fallbackMaintainer: own.repository_maintainer };
    },
    sink: createOwnerRoutedExpirySink({
      viewerIdentity: opts.viewerIdentity(),
      onOwnerDispatch: (recipient, note) => {
        enqueueOwnerNotification({
          id: `${note.trace.report_id}:${note.trace.finding_fingerprint}:${note.expires_at}:${note.urgency}`,
          recipient,
          viewer: opts.viewerIdentity(),
          channel: 'owner_inbox',
          delivered_at: new Date().toISOString(),
          report_id: note.trace.report_id,
          finding_fingerprint: note.trace.finding_fingerprint,
          rule: note.trace.rule,
          expires_at: note.expires_at,
          urgency: note.urgency,
          message: note.message,
          acknowledged: false,
        });
      },
      onViewerToast: (note) => {
        if (note.urgency === 'expired' || note.urgency === 'critical_24h') {
          opts.onWarn(
            `Exception ${note.urgency === 'expired' ? 'expired' : 'expiring soon'} · ${note.recipient}`,
            note.message,
          );
        }
      },
    }),
    schedule: (fn, ms) =>
      pagePollWhileVisible(
        () => {
          fn();
        },
        { ms, immediate: false, hidden: 'pause' },
        opts.isPageActive,
      ),
    cancel: (poller) => poller.stop(),
  });
}
