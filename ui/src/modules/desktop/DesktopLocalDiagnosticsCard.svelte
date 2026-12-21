<script lang="ts">
  // Local diagnostic summary, startup diagnostics opt-in, and redaction preview
  // card (OT-38.18, OT-38.27), split from DesktopReliabilityPanel.
  import Badge from '../../lib/components/Badge.svelte';
  import type { BadgeTone } from '../../lib/status';
  import { plural } from '../../lib/plural';
  import type { ComponentHealthEntry, LocalDiagnosticSummary } from './diagnostics';

  interface Props {
    localSummary: LocalDiagnosticSummary;
    optIn: boolean;
    bundleFeedback: string;
    onToggleOptIn: (event: Event) => void;
    onCopyRedactedSummary: () => void;
    onExportStartupBundle: () => void;
  }

  let {
    localSummary,
    optIn,
    bundleFeedback,
    onToggleOptIn,
    onCopyRedactedSummary,
    onExportStartupBundle,
  }: Props = $props();

  let showRedactionPreview = $state(true);

  function statusTone(status: ComponentHealthEntry['status']): BadgeTone {
    if (status === 'healthy') return 'ok';
    if (status === 'degraded') return 'warn';
    if (status === 'offline') return 'bad';
    return 'neutral';
  }
</script>

<article class="dr-card">
  <header class="dr-head">
    <h3 class="dr-title">Local Diagnostics &amp; Redaction</h3>
    <Badge
      tone="info"
      label={plural(localSummary.redaction_preview.total_redactions, 'redaction')}
    />
  </header>

  <label class="dr-check">
    <input type="checkbox" checked={optIn} onchange={onToggleOptIn} />
    <span>Opt in to content-free startup diagnostics</span>
  </label>

  {#if bundleFeedback}
    <p class="dr-muted">{bundleFeedback}</p>
  {/if}

  {#if localSummary.components.length > 0}
    <ul class="dr-list">
      {#each localSummary.components as comp (comp.component)}
        <li class="dr-list-row">
          <span>{comp.component}</span>
          <Badge tone={statusTone(comp.status)} label={comp.status} />
        </li>
      {/each}
    </ul>
  {/if}

  {#if showRedactionPreview && localSummary.redaction_preview.samples.length > 0}
    <div class="dr-subbox">
      <div class="dr-subhead">
        <span>Redaction preview</span>
        <button class="btn small ghost" onclick={() => (showRedactionPreview = false)}>Hide</button>
      </div>
      <ul class="dr-list">
        {#each localSummary.redaction_preview.samples as sample (sample.field + sample.before_masked)}
          <li class="dr-list-row dr-mono">
            <span>{sample.field}</span>
            <span>{sample.before_masked} → {sample.after}</span>
          </li>
        {/each}
      </ul>
    </div>
  {/if}

  <div class="dr-actions">
    <button class="btn small primary" onclick={onCopyRedactedSummary}>
      Copy redacted summary
    </button>
    <button class="btn small" onclick={onExportStartupBundle} disabled={!optIn}>
      Copy startup bundle
    </button>
  </div>
</article>

<style>
  .dr-card {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding-block: 12px;
    padding-inline: 14px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .dr-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .dr-title {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .dr-subbox {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-block: 8px;
    padding-inline: 10px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
  }
  .dr-subhead {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    font-size: var(--fs-s);
    font-weight: 500;
  }
  .dr-list {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .dr-list-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    font-size: var(--fs-s);
  }
  .dr-check {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .dr-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .dr-muted {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .dr-mono {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
</style>
