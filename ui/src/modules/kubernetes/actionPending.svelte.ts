// Reactive bridge over `actions.ts` pending set so Svelte components disable
// matching action buttons and show progress while an action is in flight.
import type { K8sResourceKind } from '../../lib/api/types';
import { isActionPending, onPendingActionsChange, type ActionDef } from './actions';

let version = $state(0);
onPendingActionsChange(() => {
  version += 1;
});

export function isPending(
  clusterId: string,
  kind: K8sResourceKind,
  ns: string,
  name: string,
  actionId: string,
): boolean {
  void version;
  return isActionPending(clusterId, kind, ns, name, actionId);
}

const PROGRESS_LABELS: Partial<Record<ActionDef['id'], string>> = {
  cronjob_trigger: 'Triggering…',
  cronjob_suspend: 'Suspending…',
  cronjob_resume: 'Resuming…',
  restart: 'Restarting…',
  delete_pod: 'Deleting…',
  rollout_promote: 'Promoting…',
  rollout_abort: 'Aborting…',
  rollout_pause: 'Pausing…',
  rollout_resume: 'Resuming…',
  rollout_retry: 'Retrying…',
  rollout_undo: 'Undoing…',
  argocd_refresh: 'Refreshing…',
  argocd_app_restart: 'Restarting…',
  argocd_terminate_op: 'Terminating…',
};

export function pendingActionLabel(def: ActionDef): string {
  return PROGRESS_LABELS[def.id] ?? `${def.label.replace(/…$/, '')}…`;
}
