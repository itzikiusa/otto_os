<script lang="ts">
  import { plural } from '../../lib/plural';
  import Icon from '../../lib/components/Icon.svelte';
  import {
    buildBlockedPreviewReport,
    comparePreviewScriptModes,
    listUnavailableLocalAssets,
    type RuntimeCspViolation,
  } from './previewAudit';

  let {
    html,
    sourceId,
    scriptsEnabled,
    compareSplit,
    runtimeViolations = [],
    activeFrameInstanceId = '',
    ontogglecompare,
  }: {
    html: string;
    sourceId: string;
    scriptsEnabled: boolean;
    compareSplit: boolean;
    runtimeViolations?: readonly RuntimeCspViolation[];
    activeFrameInstanceId?: string;
    ontogglecompare: () => void;
  } = $props();

  type AuditTab = 'assets' | 'modes' | 'blocked';
  let openTab = $state<AuditTab | null>(null);
  let lastSourceId = '';

  // Never carry audit drawers across local files.
  $effect(() => {
    if (lastSourceId && lastSourceId !== sourceId) {
      openTab = null;
    }
    lastSourceId = sourceId;
  });

  const unavailableAssets = $derived(listUnavailableLocalAssets(html, sourceId));
  const modeComparison = $derived(comparePreviewScriptModes(html, sourceId));
  const blockedReport = $derived(
    buildBlockedPreviewReport(html, sourceId, scriptsEnabled, runtimeViolations, activeFrameInstanceId),
  );

  function toggleTab(tab: AuditTab): void {
    openTab = openTab === tab ? null : tab;
  }
</script>

<div class="lpi-wrap" data-testid="local-preview-inspector" data-source-id={sourceId}>
  <div class="lpi-bar">
    <button
      type="button"
      class="lpi-btn"
      class:active={openTab === 'assets'}
      class:warn={unavailableAssets.length > 0}
      aria-expanded={openTab === 'assets'}
      onclick={() => toggleTab('assets')}
      data-testid="preview-unavailable-assets-btn"
    >
      <Icon name="file" size={12} />
      <span>{plural(unavailableAssets.length, 'unavailable local asset')}</span>
    </button>

    <button
      type="button"
      class="lpi-btn"
      class:active={openTab === 'modes'}
      aria-expanded={openTab === 'modes'}
      onclick={() => toggleTab('modes')}
      data-testid="preview-script-compare-btn"
    >
      <Icon name="columns" size={12} />
      <span>Script mode diff</span>
    </button>

    <button
      type="button"
      class="lpi-btn"
      class:active={compareSplit}
      aria-pressed={compareSplit}
      onclick={ontogglecompare}
      data-testid="preview-split-compare-btn"
    >
      <Icon name="split" size={12} />
      <span>{compareSplit ? 'Exit side-by-side' : 'Compare disabled vs sandboxed'}</span>
    </button>

    <button
      type="button"
      class="lpi-btn"
      class:active={openTab === 'blocked'}
      class:warn={blockedReport.totalBlocked > 0}
      aria-expanded={openTab === 'blocked'}
      onclick={() => toggleTab('blocked')}
      data-testid="preview-blocked-report-btn"
    >
      <Icon name="shield" size={12} />
      <span>{plural(blockedReport.totalBlocked, 'blocked resource')}</span>
    </button>
  </div>

  {#if openTab === 'assets'}
    <div class="lpi-panel" data-testid="preview-unavailable-assets-panel">
      <div class="lpi-head">
        <strong>Local assets unavailable in standalone preview</strong>
        <span class="lpi-dim">{sourceId}</span>
      </div>
      {#if unavailableAssets.length === 0}
        <p class="lpi-dim">No missing sibling local assets detected.</p>
      {:else}
        <ul class="lpi-list">
          {#each unavailableAssets as asset, i (i)}
            <li>
              <code dir="ltr">{asset.rawRef}</code>
              <span class="lpi-dim">&lt;{asset.tag} {asset.attribute}&gt; · {asset.assetKind} · {asset.reason}</span>
            </li>
          {/each}
        </ul>
      {/if}
    </div>
  {:else if openTab === 'modes'}
    <div class="lpi-panel" data-testid="preview-script-compare-panel">
      <div class="lpi-head">
        <strong>Scripts disabled vs sandboxed comparison</strong>
        <span class="lpi-dim">{sourceId}</span>
      </div>
      <p class="lpi-copy">{modeComparison.summary}</p>
      <div class="lpi-grid">
        <div class="lpi-col">
          <div class="lpi-col-head">Scripts disabled (sandbox="")</div>
          <ul class="lpi-list">
            {#each modeComparison.disabledBehavior as line, i (i)}
              <li>{line}</li>
            {/each}
          </ul>
        </div>
        <div class="lpi-col">
          <div class="lpi-col-head">Sandboxed scripts (allow-scripts)</div>
          <ul class="lpi-list">
            {#each modeComparison.sandboxedBehavior as line, i (i)}
              <li>{line}</li>
            {/each}
          </ul>
        </div>
      </div>
    </div>
  {:else if openTab === 'blocked'}
    <div class="lpi-panel" data-testid="preview-blocked-report-panel">
      <div class="lpi-head">
        <strong>Blocked preview resources report</strong>
        <span class="lpi-dim">{blockedReport.summary}</span>
      </div>
      {#if blockedReport.items.length === 0}
        <p class="lpi-dim">Nothing was blocked in this standalone preview.</p>
      {:else}
        <ul class="lpi-list">
          {#each blockedReport.items as item, i (i)}
            <li>
              <span class="lpi-item-title">
                {item.userReason}
                <span class="lpi-dim">[{item.detectionSource === 'runtime' ? 'Observed at runtime' : 'Static policy'}]</span>
              </span>
              <span class="lpi-dim">Policy: {item.policyRule} · Target: <code dir="ltr">{item.target}</code></span>
            </li>
          {/each}
        </ul>
      {/if}
    </div>
  {/if}
</div>

<style>
  .lpi-wrap {
    border-block-end: 1px solid var(--border);
    background: var(--surface);
    display: flex;
    flex-direction: column;
  }
  .lpi-bar {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    padding-block: 6px;
    padding-inline: 10px;
  }
  .lpi-btn {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding-block: 2px;
    padding-inline: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .lpi-btn:hover {
    border-color: var(--accent-text);
    color: var(--accent-text);
  }
  .lpi-btn.active {
    background: var(--accent-soft);
    border-color: var(--accent-text);
    color: var(--accent-text);
  }
  .lpi-btn.warn {
    background: var(--warning-soft);
    color: var(--warning);
  }
  .lpi-panel {
    padding-block: 8px;
    padding-inline: 12px;
    border-block-start: 1px solid var(--separator);
    background: var(--bg);
    display: flex;
    flex-direction: column;
    gap: 6px;
    max-block-size: 220px;
    overflow-y: auto;
    font-size: var(--fs-xs);
  }
  .lpi-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
  }
  .lpi-head strong {
    font-weight: 600;
    color: var(--text);
  }
  .lpi-copy,
  .lpi-dim {
    margin: 0;
  }
  .lpi-dim {
    color: var(--text-dim);
  }
  .lpi-list {
    margin: 0;
    padding-inline-start: 16px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .lpi-list li {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .lpi-list code {
    font-family: var(--font-mono);
    overflow-wrap: anywhere;
  }
  .lpi-item-title {
    color: var(--text);
    font-weight: 500;
  }
  .lpi-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
    gap: 8px;
  }
  .lpi-col {
    padding-block: 6px;
    padding-inline: 8px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-s);
    background: var(--surface);
  }
  .lpi-col-head {
    font-weight: 600;
    margin-block-end: 4px;
    color: var(--text);
  }
</style>
