<script lang="ts">
  // Ended / crash-recovery overlay for RemoteLiveView (OT-23.03).
  // Shows safe recovery details and clearly warns when a pending form
  // submission was NOT resubmitted so the person can review and submit manually.
  import Icon from '../../../lib/components/Icon.svelte';
  import { closedReason } from './protocol';
  import type { TabRecoveryDecision } from '../recovery';

  interface Props {
    reason: string;
    crashDecision: TabRecoveryDecision | null;
    onretry: () => void;
    onreader?: () => void;
  }
  let { reason, crashDecision, onretry, onreader }: Props = $props();
</script>

<div class="center ended" data-testid="live-ended">
  <h2>{crashDecision ? 'Renderer crashed — safe recovery ready' : 'The live session ended'}</h2>
  <p>{crashDecision ? crashDecision.reason : (reason || closedReason('closed'))}</p>
  {#if crashDecision?.resubmit_blocked && crashDecision.pending_form}
    <p class="recovery-warn" data-testid="live-recovery-form-hold">
      Pending {crashDecision.pending_form.method} form submission
      {#if crashDecision.pending_form.action_target}to {crashDecision.pending_form.action_target}{/if}
      was not resubmitted. Restore the safe page to review and submit manually.
    </p>
  {/if}
  <div class="rl-row">
    <button class="btn primary" onclick={onretry}>
      <Icon name="refresh" size={13} />
      {crashDecision ? 'Restore safe page' : 'Reconnect'}
    </button>
    {#if onreader}<button class="btn ghost" onclick={onreader}>Switch to Reader</button>{/if}
  </div>
</div>

<style>
  .center {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 8px;
    font-size: var(--fs-m);
  }
  .center.ended {
    pointer-events: auto;
    background: color-mix(in srgb, var(--bg) 88%, transparent);
    color: var(--text);
    text-align: center;
    padding: 16px;
  }
  .ended h2 {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  .ended p {
    margin: 0;
    color: var(--text-dim);
    max-width: 44ch;
  }
  .ended .recovery-warn {
    padding-block: 6px;
    padding-inline: 10px;
    border-radius: var(--radius-s);
    border: 1px solid color-mix(in srgb, var(--warning) 40%, transparent);
    background: var(--warning-soft);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .ended .rl-row {
    display: flex;
    gap: 6px;
    margin-block-start: 4px;
  }
</style>
