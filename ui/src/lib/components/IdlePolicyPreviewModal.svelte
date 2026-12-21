<script lang="ts">
  // Idle suspension policy impact preview modal (OT-05.16).
  // Shows which open tabs will suspend immediately, suspend sooner, stay
  // protected (working or stay-awake), or remain unaffected BEFORE applying.
  import { untrack } from 'svelte';
  import Modal from './Modal.svelte';
  import Badge from './Badge.svelte';
  import { plural } from '../plural';
  import {
    previewIdlePolicyChange,
    type IdlePolicySpec,
    type IdlePolicyTabCandidate,
  } from '../idlePolicyPreview';

  let {
    tabs,
    currentPolicy,
    initialNextPolicy,
    onapply,
    onclose,
  }: {
    tabs: readonly IdlePolicyTabCandidate[];
    currentPolicy: IdlePolicySpec;
    initialNextPolicy?: IdlePolicySpec;
    onapply: (next: IdlePolicySpec) => void | Promise<void>;
    onclose: () => void;
  } = $props();

  // A custom grace set through the API may be a fraction of a minute.
  const originalSecs = untrack(() => (initialNextPolicy ?? currentPolicy).manualGraceSecs);
  let manualMins = $state(originalSecs / 60);
  const unchanged = $derived(manualMins === originalSecs / 60);
  const validGrace = $derived(unchanged || (Number.isInteger(manualMins) && manualMins >= 0 && manualMins <= 10080));
  let saving = $state(false);

  const nextPolicy = $derived<IdlePolicySpec>({
    manualGraceSecs: unchanged || !validGrace ? originalSecs : manualMins * 60,
    engineGraceSecs: currentPolicy.engineGraceSecs,
  });

  const preview = $derived(
    previewIdlePolicyChange(tabs, currentPolicy, nextPolicy, Date.now()),
  );

  async function confirmApply(): Promise<void> {
    if (saving || !validGrace) return;
    saving = true;
    try {
      await onapply(nextPolicy);
      onclose();
    } finally {
      saving = false;
    }
  }
</script>

<Modal title="Preview idle suspension policy" width={540} dismissable={!saving} {onclose}>
  <div class="idle-preview" data-testid="idle-policy-preview-modal">
    <p class="lead">
      Review how open tabs will be affected before saving a new idle suspension grace window.
    </p>

    <div class="policy-inputs">
      <label class="policy-field">
        <span>Your sessions (minutes, 0 = never)</span>
        <input type="number" min="0" max="10080" bind:value={manualMins} disabled={saving} aria-invalid={!validGrace} />
        {#if !validGrace}<span>Enter a whole number from 0 to 10080.</span>{/if}
      </label>
      <label class="policy-field">
        <span>Background / agent sessions (minutes)</span>
        <input type="number" value={currentPolicy.engineGraceSecs / 60} readonly />
      </label>
    </div>

    <div class="summary-row" data-testid="idle-policy-summary">
      {#if preview.immediateSuspendCount > 0}
        <Badge
          tone="bad"
          label={`${plural(preview.immediateSuspendCount, 'tab')} will suspend now`}
        />
      {/if}
      {#if preview.soonerSuspendCount > 0}
        <Badge
          tone="warn"
          label={`${plural(preview.soonerSuspendCount, 'tab')} will suspend sooner`}
        />
      {/if}
      <Badge
        tone="ok"
        variant="outline"
        label={`${plural(preview.protectedCount, 'tab')} protected`}
      />
      <Badge
        tone="neutral"
        variant="outline"
        label={`${plural(preview.unaffectedCount, 'tab')} unaffected`}
      />
    </div>

    {#if !tabs.length}<p>No live agent sessions.</p>{/if}
    <div class="impact-list" role="list" aria-label="Affected tabs">
      {#each preview.impacts as row (row.sessionId)}
        <div class="impact-row {row.impact}" role="listitem" data-impact={row.impact}>
          <div class="impact-head">
            <span class="impact-name">{row.name}</span>
            <span class="impact-tag">{row.impact.replace(/_/g, ' ')}</span>
          </div>
          <span class="impact-reason">{row.reason}</span>
        </div>
      {/each}
    </div>

    <div class="modal-actions">
      <button type="button" class="btn ghost" disabled={saving} onclick={onclose}>Cancel</button>
      <button type="button" class="btn primary" disabled={saving || !validGrace} onclick={confirmApply}>
        Apply policy
      </button>
    </div>
  </div>
</Modal>

<style>
  .idle-preview {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .lead {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .policy-inputs {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: var(--sp-3);
  }
  .policy-field {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .policy-field input {
    font-size: var(--fs-s);
    padding-block: 6px;
    padding-inline: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text);
  }
  .summary-row {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-2);
  }
  .impact-list {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    max-block-size: 260px;
    overflow-y: auto;
  }
  .impact-row {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding-block: 6px;
    padding-inline: 10px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface-2);
  }
  .impact-row.will_suspend_immediately {
    border-color: var(--danger);
    background: var(--danger-soft);
  }
  .impact-row.will_suspend_sooner {
    border-color: var(--warning);
    background: var(--warning-soft);
  }
  .impact-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
  }
  .impact-name {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
  }
  .impact-tag {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    text-transform: capitalize;
  }
  .impact-reason {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .modal-actions {
    display: flex;
    justify-content: flex-end;
    gap: var(--sp-2);
  }
</style>
