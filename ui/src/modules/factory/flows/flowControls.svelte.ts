import { SvelteSet } from 'svelte/reactivity';
import type { FlowControlAction, ThreadFlowRun, ThreadFlowStep } from '../../../lib/api/types';
import { confirmer } from '../../../lib/confirm.svelte';
import { toastError } from '../../../lib/toastError';
import { threadFlows } from './threadFlowsStore.svelte';

const pending = new SvelteSet<string>();
export const flowControlsPending: ReadonlySet<string> = pending;

/** Adoption imports the lead thread's last reply after the flow stopped. The
 * server looks the reply up and validates it before it continues the failed
 * step, so any run with a lead thread may offer it. */
export function hasFlowReply(run: ThreadFlowRun): boolean {
  return !!run.root_session_id;
}

export async function controlFlow(
  run: ThreadFlowRun,
  action: FlowControlAction,
  { step, adoptReply }: { step?: ThreadFlowStep; adoptReply?: boolean } = {},
): Promise<void> {
  if (pending.has(run.id)) return;
  pending.add(run.id);
  try {
    if (action === 'cancel') {
      const failed = run.status === 'failed';
      const body = failed
        ? 'This removes the flow’s worktrees, including uncommitted agent changes.'
        : 'Running agents stop and the flow’s worktrees are removed. Integrated changes stay in your checkout.';
      if (!await confirmer.ask(body, {
        title: failed ? `Discard “${run.title}”?` : `Cancel “${run.title}”?`,
        confirmLabel: failed ? 'Discard flow' : 'Cancel flow',
        danger: true,
      })) return;
    }
    if (action === 'skip_step') {
      if (!step || !await confirmer.ask('The flow will continue without completing this step.', {
        title: `Skip “${step.title}”?`,
        confirmLabel: 'Skip step',
        danger: true,
      })) return;
    }
    await threadFlows.control(run.id, action, step?.step_key, adoptReply);
  } catch (e) {
    toastError('Couldn’t change the flow', e);
  } finally {
    pending.delete(run.id);
  }
}
