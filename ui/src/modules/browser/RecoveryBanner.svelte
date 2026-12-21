<script lang="ts">
  // Calm crash-recovery banner for a `(workspaceId, userId)` research session
  // (OT-23.03): restores safe GET tabs and saved marks via the daemon's safe
  // recover endpoint while leaving any pending POST/mutating form submission
  // explicitly manual, acknowledging ONLY successful restores and keeping
  // failed entries available for retry.
  import Notice from '../../lib/components/Notice.svelte';
  import { plural } from '../../lib/plural';
  import { browser } from '../../lib/stores/browser.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import {
    acknowledgeRecoveredTab,
    clearDaemonRecoveryPlan,
    clearRecoveryScope,
    recoverDaemonLiveTab,
    type SessionRecoveryPlan,
    type TabRecoveryDecision,
  } from './recovery';

  interface Props {
    workspaceId: string | null;
    userId: string;
    plan: SessionRecoveryPlan | null;
    /** Optional host hook that recovers a tab (including explicitly reconnecting
     *  an already-selected RemoteLiveView) and returns `true` ONLY on success. */
    onrecovertab?: (decision: TabRecoveryDecision) => Promise<boolean>;
    onrefresh: () => void | Promise<void>;
  }
  let { workspaceId, userId, plan, onrecovertab, onrefresh }: Props = $props();
  let restoring = $state(false);

  async function restoreSingleTab(decision: TabRecoveryDecision): Promise<boolean> {
    if (onrecovertab) {
      return await onrecovertab(decision);
    }
    const existing = browser.tabs.find((t) => t.id === decision.tab_id);
    if (existing?.mode === 'live') {
      await recoverDaemonLiveTab(existing.id);
      browser.select(existing.id);
      return true;
    }
    if (decision.restore_url) {
      if (existing) {
        browser.select(existing.id);
        if (existing.url !== decision.restore_url) {
          await browser.navigate(decision.restore_url);
        }
      } else {
        await browser.openTab(decision.restore_url);
      }
      return true;
    }
    return true;
  }

  async function restoreSafeTabs(): Promise<void> {
    if (!plan || !workspaceId || restoring) return;
    restoring = true;
    let succeeded = 0;
    let failed = 0;
    let lastErr: unknown = null;
    try {
      for (const decision of plan.tabs) {
        try {
          const ok = await restoreSingleTab(decision);
          if (ok) {
            acknowledgeRecoveredTab(workspaceId, userId, decision.tab_id);
            succeeded += 1;
          } else {
            failed += 1;
          }
        } catch (err) {
          failed += 1;
          lastErr = err;
        }
      }
      await onrefresh();
      if (failed === 0 && succeeded > 0) {
        toasts.info(
          'Restored safe tabs and marks',
          plan.blocked_form_count > 0
            ? `${plural(plan.blocked_form_count, 'pending form submission')} left manual and not resubmitted.`
            : 'All read-only locations restored.',
        );
      } else if (failed > 0 && succeeded > 0) {
        toasts.warn(
          `Restored ${plural(succeeded, 'tab')}; ${plural(failed, 'tab')} failed`,
          'Failed tabs remain available in the recovery banner so you can retry.',
        );
      } else if (failed > 0) {
        if (lastErr) toastError('Couldn’t restore crashed tabs', lastErr);
        else toasts.warn('Couldn’t restore crashed tabs', 'The crashed tabs remain available to retry.');
      }
    } finally {
      restoring = false;
    }
  }

  async function dismiss(): Promise<void> {
    if (!workspaceId) return;
    clearRecoveryScope(workspaceId, userId);
    await clearDaemonRecoveryPlan(workspaceId);
    await onrefresh();
  }
</script>

{#if plan && plan.tabs.length > 0}
  <Notice
    tone={plan.blocked_form_count > 0 ? 'warn' : 'info'}
    title={`Recover ${plural(plan.tabs.length, 'tab')} after renderer crash`}
    action={{ label: restoring ? 'Restoring…' : 'Restore safe tabs', onclick: () => void restoreSafeTabs() }}
    ondismiss={() => void dismiss()}
    testid="browser-recovery-notice"
  >
    {plural(plan.safe_restorable_count, 'safe location')}
    {#if plan.preserved_annotation_count > 0}
      · {plural(plan.preserved_annotation_count, 'saved mark')} preserved
    {/if}
    {#if plan.blocked_form_count > 0}
      · {plural(plan.blocked_form_count, 'pending form submission')} left manual (never auto-resubmitted)
    {/if}
  </Notice>
{/if}
