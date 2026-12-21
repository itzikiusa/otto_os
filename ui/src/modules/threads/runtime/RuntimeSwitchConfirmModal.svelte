<script lang="ts">
  // Pre-send provider/account switch preview & confirmation dialog:
  // - OT-04.04: Shows resolved destination model, context window & token budget
  // - OT-04.09: Lets user select & confirm destination-specific effort alternative
  // - OT-04.13: Lets user exclude sensitive/private turns before handoff
  // - OT-04.25: Warns clearly before switching billing boundaries
  import Modal from '../../../lib/components/Modal.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { api } from '../../../lib/api/client';
  import { announceShown } from '../../../lib/announce.svelte';
  import {
    buildConfirmedSwitchPromptFields,
    buildSwitchPreviewRequest,
    canConfirmSwitchPreview,
    fetchSwitchPreview,
    type PendingSwitchDispatch,
    type SwitchPreviewResponse,
    type SwitchTransferPayload,
    type SwitchTurnOption,
  } from './switchPreviewFlow';

  interface Props {
    sessionId: string;
    pending: PendingSwitchDispatch;
    turnOptions: readonly SwitchTurnOption[];
    oncancel: () => void;
    onconfirm: (transfer: SwitchTransferPayload) => void;
  }

  let { sessionId, pending, turnOptions, oncancel, onconfirm }: Props = $props();

  let excludedIds = $state<string[]>([]);
  let selectedEffort = $state<string>('');
  let preview = $state.raw<SwitchPreviewResponse | null>(null);
  let loading = $state(true);
  let loadError = $state<string | null>(null);
  let reqSeq = 0;

  const excludedNumbers = $derived(
    turnOptions.filter((t) => excludedIds.includes(t.turnId)).map((t) => t.turnNumber),
  );

  async function refreshPreview(): Promise<void> {
    const seq = ++reqSeq;
    loading = true;
    loadError = null;
    try {
      const body = buildSwitchPreviewRequest({
        provider: pending.provider,
        account_id: pending.accountId,
        model: pending.model,
        effort: pending.effort,
        incomingText: pending.finalPrompt,
        excludedTurnIds: excludedIds,
        excludedTurnNumbers: excludedNumbers,
        confirmedEffort: selectedEffort || null,
      });
      const res = await fetchSwitchPreview(sessionId, body, (p, b) => api.post(p, b));
      if (seq !== reqSeq) return;
      preview = res;
      const prop = res.control_check.effort_proposal;
      if (prop?.requires_confirmation && !selectedEffort && prop.suggested_effort) {
        selectedEffort = prop.suggested_effort;
      }
    } catch (e) {
      if (seq !== reqSeq) return;
      loadError = e instanceof Error ? e.message : 'Couldn’t load switch preview.';
    } finally {
      if (seq === reqSeq) loading = false;
    }
  }

  $effect(() => {
    void excludedIds;
    void refreshPreview();
  });

  function toggleTurn(turnId: string): void {
    excludedIds = excludedIds.includes(turnId)
      ? excludedIds.filter((id) => id !== turnId)
      : [...excludedIds, turnId];
  }

  const gate = $derived(canConfirmSwitchPreview(preview, selectedEffort));
  const report = $derived(preview?.handoff.plan?.report ?? null);
  const effortProp = $derived(preview?.control_check.effort_proposal ?? null);
  const billing = $derived(preview?.billing_flag ?? null);

  function submitConfirmed(): void {
    if (!gate.allowed || loading) return;
    onconfirm(
      buildConfirmedSwitchPromptFields({
        excludedTurnIds: excludedIds,
        excludedTurnNumbers: excludedNumbers,
        confirmedEffort: effortProp?.requires_confirmation ? selectedEffort : null,
      }),
    );
  }
</script>

<Modal title="Review handoff before switching" width={540} onclose={oncancel}>
  <div class="sw-modal" data-testid="runtime-switch-preview-modal">
    {#if loadError}
      <div class="sw-banner sw-danger" use:announceShown={{ text: loadError, assertive: true }}>
        <Icon name="warning" size={14} />
        <span>{loadError}</span>
      </div>
    {:else if loading && !preview}
      <p class="sw-muted">Computing context handoff preview…</p>
    {:else if preview}
      <div class="sw-route" data-testid="switch-preview-route">
        <div class="sw-endpoint">
          <span class="sw-k">From</span>
          <strong>{preview.handoff.source_account.label}</strong>
        </div>
        <Icon name="chevronRight" size={14} />
        <div class="sw-endpoint">
          <span class="sw-k">To</span>
          <strong>{preview.handoff.destination_account.label}</strong>
          {#if preview.handoff.destination_model}
            <span class="sw-model mono">{preview.handoff.destination_model}</span>
          {/if}
        </div>
      </div>

      {#if report}
        <div class="sw-stats" data-testid="switch-preview-budget">
          <span>
            Estimated handoff:
            <strong>~{(report.used_tokens ?? 0).toLocaleString('en-US')}</strong>
            / {(report.budget_tokens ?? 0).toLocaleString('en-US')} tokens
          </span>
          {#if report.destination_window_tokens}
            <span class="sw-muted">Window {report.destination_window_tokens.toLocaleString('en-US')}</span>
          {/if}
          {#if report.omitted_turns?.length}
            <span class="sw-muted">{report.omitted_turns.length} omitted</span>
          {/if}
        </div>
      {/if}

      {#if billing?.requires_warning}
        <div
          class="sw-banner"
          class:sw-danger={billing.severity === 'blocked'}
          class:sw-warn={billing.severity !== 'blocked'}
          data-testid="switch-preview-billing-warning"
          use:announceShown={{ text: `${billing.headline}: ${billing.detail}`, assertive: false }}
        >
          <Icon name="warning" size={14} />
          <div>
            <strong>{billing.headline}</strong>
            <p>{billing.detail}</p>
          </div>
        </div>
      {/if}

      {#if preview.workspace_pin_decision && !preview.workspace_pin_decision.selectable}
        <div class="sw-banner sw-danger" data-testid="switch-preview-pin-blocked">
          <Icon name="shield" size={14} />
          <span>{preview.workspace_pin_decision.reason}</span>
        </div>
      {/if}

      {#if effortProp?.requires_confirmation}
        <div class="sw-section sw-warn-box" data-testid="switch-preview-effort-proposal">
          <strong>Choose reasoning effort for destination</strong>
          <p>{effortProp.explanation}</p>
          <div class="sw-effort-choices" role="radiogroup" aria-label="Destination reasoning effort">
            {#each effortProp.supported_efforts as level (level)}
              <button
                type="button"
                class="sw-chip"
                class:active={selectedEffort === level}
                aria-pressed={selectedEffort === level}
                onclick={() => (selectedEffort = level)}
              >
                {level}{level === effortProp.suggested_effort ? ' (recommended)' : ''}
              </button>
            {/each}
          </div>
        </div>
      {/if}

      {#if turnOptions.length > 0}
        <div class="sw-section" data-testid="switch-preview-exclusions">
          <div class="sw-sec-head">
            <strong>Exclude turns from handoff (optional)</strong>
            <span class="sw-muted">Source thread history stays intact</span>
          </div>
          <div class="sw-turns">
            {#each turnOptions as t (t.turnId)}
              <label class="sw-turn-row">
                <input
                  type="checkbox"
                  checked={excludedIds.includes(t.turnId)}
                  onchange={() => toggleTurn(t.turnId)}
                />
                <span class="sw-turn-num">#{t.turnNumber}</span>
                <span class="ellipsis" dir="auto">{t.preview}</span>
              </label>
            {/each}
          </div>
        </div>
      {/if}

      {#if gate.blockReason}
        <p class="sw-block-note">{gate.blockReason}</p>
      {/if}
    {/if}

    <div class="sw-actions">
      <button type="button" class="btn ghost" onclick={oncancel}>Cancel</button>
      <button
        type="button"
        class="btn primary"
        disabled={loading || !gate.allowed}
        data-testid="switch-preview-confirm"
        onclick={submitConfirmed}
      >
        {loading ? 'Updating…' : 'Confirm & send'}
      </button>
    </div>
  </div>
</Modal>

<style>
  .sw-modal { display: flex; flex-direction: column; gap: var(--sp-4); }
  .sw-route {
    display: flex; align-items: center; gap: var(--sp-4);
    padding-block: var(--sp-3); padding-inline: var(--sp-4);
    border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface);
  }
  .sw-endpoint { display: flex; flex-direction: column; gap: 2px; min-inline-size: 0; flex: 1; }
  .sw-k { font-size: var(--fs-xs); color: var(--text-dim); }
  .sw-model { font-size: var(--fs-xs); color: var(--text-dim); }
  .sw-stats {
    display: flex; flex-wrap: wrap; gap: var(--sp-3); align-items: center;
    font-size: var(--fs-s); font-variant-numeric: tabular-nums;
  }
  .sw-muted { color: var(--text-dim); font-size: var(--fs-xs); }
  .sw-banner {
    display: flex; gap: var(--sp-3); align-items: flex-start;
    padding-block: var(--sp-3); padding-inline: var(--sp-4);
    border-radius: var(--radius-m); font-size: var(--fs-s);
  }
  .sw-banner p { margin: 2px 0 0; font-size: var(--fs-xs); color: var(--text-dim); }
  .sw-warn { border: 1px solid color-mix(in srgb, var(--warning) 45%, var(--border)); background: var(--warning-soft); }
  .sw-danger { border: 1px solid color-mix(in srgb, var(--danger) 45%, var(--border)); background: var(--danger-soft); color: var(--danger); }
  .sw-section {
    display: flex; flex-direction: column; gap: var(--sp-2);
    padding-block: var(--sp-3); padding-inline: var(--sp-4);
    border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface);
  }
  .sw-warn-box { border-color: color-mix(in srgb, var(--warning) 45%, var(--border)); background: var(--warning-soft); }
  .sw-section p { margin: 0; font-size: var(--fs-xs); color: var(--text-dim); }
  .sw-sec-head { display: flex; justify-content: space-between; align-items: baseline; gap: var(--sp-2); flex-wrap: wrap; }
  .sw-effort-choices { display: flex; flex-wrap: wrap; gap: var(--sp-2); margin-block-start: var(--sp-1); }
  .sw-chip {
    padding-block: 4px; padding-inline: 10px; border: 1px solid var(--border); border-radius: var(--radius-s);
    background: var(--bg); color: var(--text); font: inherit; font-size: var(--fs-xs); cursor: pointer;
  }
  .sw-chip.active { border-color: var(--accent-line-strong); background: var(--accent-soft); color: var(--accent-text); }
  .sw-turns { display: flex; flex-direction: column; gap: 4px; max-block-size: 160px; overflow-y: auto; }
  .sw-turn-row { display: flex; align-items: center; gap: var(--sp-2); font-size: var(--fs-xs); cursor: pointer; }
  .sw-turn-num { color: var(--text-dim); font-variant-numeric: tabular-nums; flex-shrink: 0; }
  .sw-block-note { margin: 0; font-size: var(--fs-xs); color: var(--danger); }
  .sw-actions { display: flex; justify-content: flex-end; gap: var(--sp-2); padding-block-start: var(--sp-2); }
</style>
