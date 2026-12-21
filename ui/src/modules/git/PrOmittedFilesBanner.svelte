<script lang="ts">
  // OT-14.26: Accounts explicitly for every deferred and omitted path in a large
  // PR manifest (provider truncation, binary, generated, patch byte cap) and
  // surfaces revision-mismatch errors if the provider returned patch content for
  // a different commit/base than expected.
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { formatNumber } from '../../lib/intlCache';
  import {
    filterOmittedLedger,
    omittedReasonLabel,
    type OmissionLedger,
    type OmittedPathReason,
    type RevisionMismatchError,
  } from './prLargeDiffLoader';

  interface Props {
    ledger: OmissionLedger;
    revisionMismatch?: RevisionMismatchError | null;
    /** Jump to a path that is in the manifest (e.g. deferred / patch_byte_cap / binary). */
    onselectpath?: (path: string) => void;
    /** Reload the PR diff after a revision mismatch. */
    onreload?: () => void;
    ondismissmismatch?: () => void;
  }
  let {
    ledger,
    revisionMismatch = null,
    onselectpath,
    onreload,
    ondismissmismatch,
  }: Props = $props();

  let ledgerOpen = $state(false);
  let searchQuery = $state('');
  let reasonFilter = $state<OmittedPathReason | 'all'>('all');

  const showBanner = $derived(
    revisionMismatch !== null ||
      ledger.truncated ||
      ledger.totalOmitted > 0 ||
      ledger.deferredCount >= 25,
  );

  const filteredOmitted = $derived(
    filterOmittedLedger(ledger.omittedEntries, searchQuery, reasonFilter),
  );

  const activeReasons = $derived.by(() => {
    const reasons: { key: OmittedPathReason; count: number }[] = [];
    const order: OmittedPathReason[] = [
      'provider_truncation',
      'patch_byte_cap',
      'binary_file',
      'generated_file',
      'file_limit_cap',
    ];
    for (const key of order) {
      const count = ledger.byReason[key];
      if (count > 0) reasons.push({ key, count });
    }
    return reasons;
  });
</script>

{#if showBanner}
  <section class="pob-wrap" aria-label="Large pull request file accounting" data-testid="pr-omitted-files-banner">
    {#if revisionMismatch}
      <div class="pob-mismatch" role="group" aria-label="Revision mismatch detected" data-testid="pr-revision-mismatch">
        <div class="pob-head">
          <Icon name="warning" size={14} />
          <span class="pob-title">Revision mismatch — patch not rendered</span>
          <Badge tone="bad" label={revisionMismatch.kind === 'base_mismatch' ? 'Base mismatch' : 'Head mismatch'} />
        </div>
        <p class="pob-text">{revisionMismatch.message}</p>
        <div class="pob-actions">
          {#if onreload}
            <button type="button" class="btn small primary" onclick={onreload}>
              <Icon name="refresh" size={12} /> Reload PR diff
            </button>
          {/if}
          {#if ondismissmismatch}
            <button type="button" class="btn small ghost" onclick={ondismissmismatch}>Dismiss</button>
          {/if}
        </div>
      </div>
    {/if}

    {#if ledger.truncated || ledger.totalOmitted > 0 || ledger.deferredCount >= 25}
      <div class="pob-ledger" class:truncated={ledger.truncated}>
        <div class="pob-row">
          <Icon name={ledger.truncated ? 'warning' : 'layers'} size={14} />
          <span class="pob-summary" data-testid="pr-omitted-summary">{ledger.summaryLine}</span>
          {#if ledger.truncated}
            <Badge tone="warn" label="Truncated" />
          {/if}
          <span class="grow"></span>
          {#if ledger.omittedEntries.length > 0 || ledger.providerTruncatedUnlistedCount > 0}
            <button
              type="button"
              class="btn small ghost"
              aria-expanded={ledgerOpen}
              onclick={() => (ledgerOpen = !ledgerOpen)}
            >
              {ledgerOpen ? 'Hide omitted ledger' : `Inspect omitted (${formatNumber(ledger.totalOmitted)})`}
            </button>
          {/if}
        </div>

        {#if activeReasons.length > 0}
          <div class="pob-reasons">
            {#each activeReasons as r (r.key)}
              <Badge
                tone={r.key === 'provider_truncation' || r.key === 'patch_byte_cap' ? 'warn' : 'neutral'}
                label="{omittedReasonLabel(r.key)}: {formatNumber(r.count)}"
              />
            {/each}
          </div>
        {/if}

        {#if ledgerOpen}
          <div class="pob-panel" data-testid="pr-omitted-ledger-panel">
            {#if ledger.providerTruncatedUnlistedCount > 0}
              <p class="pob-unlisted">
                {formatNumber(ledger.providerTruncatedUnlistedCount)} additional changed {ledger.providerTruncatedUnlistedCount === 1 ? 'file was' : 'files were'} omitted from the provider’s file list due to API truncation ({formatNumber(ledger.manifestFileCount)} listed of {formatNumber(ledger.reportedTotalFiles)} total).
              </p>
            {/if}

            {#if ledger.omittedEntries.length > 0}
              <div class="pob-controls">
                <input
                  dir="ltr"
                  type="search"
                  class="input pob-search"
                  aria-label="Filter omitted file paths"
                  placeholder="Search omitted paths…"
                  bind:value={searchQuery}
                />
                <select class="input pob-filter" aria-label="Filter omitted paths by reason" bind:value={reasonFilter}>
                  <option value="all">All reasons ({formatNumber(ledger.omittedEntries.length)})</option>
                  {#each activeReasons as r (r.key)}
                    <option value={r.key}>{omittedReasonLabel(r.key)} ({formatNumber(r.count)})</option>
                  {/each}
                </select>
              </div>

              {#if filteredOmitted.length === 0}
                <p class="dim pob-empty">No omitted paths match “{searchQuery}”.</p>
              {:else}
                <ul class="pob-list">
                  {#each filteredOmitted.slice(0, 60) as entry (entry.path + ':' + entry.reason)}
                    <li class="pob-entry">
                      {#if onselectpath && entry.reason !== 'provider_truncation'}
                        <button
                          type="button"
                          class="pob-path-btn mono"
                          dir="ltr"
                          title={entry.path}
                          onclick={() => onselectpath(entry.path)}
                        >{entry.path}</button>
                      {:else}
                        <span class="pob-path mono" dir="ltr" title={entry.path}>{entry.path}</span>
                      {/if}
                      <Badge
                        tone={entry.reason === 'provider_truncation' || entry.reason === 'patch_byte_cap' ? 'warn' : 'neutral'}
                        label={omittedReasonLabel(entry.reason)}
                      />
                    </li>
                  {/each}
                  {#if filteredOmitted.length > 60}
                    <li class="dim pob-more">
                      Showing first 60 of {formatNumber(filteredOmitted.length)} matching omitted paths — refine search to narrow.
                    </li>
                  {/if}
                </ul>
              {/if}
            {/if}
          </div>
        {/if}
      </div>
    {/if}
  </section>
{/if}

<style>
  .pob-wrap {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 12px 0;
    font-size: var(--fs-xs);
  }
  .pob-mismatch {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 12px;
    border-radius: var(--radius-m);
    border: 1px solid color-mix(in srgb, var(--danger) 45%, var(--border));
    background: var(--danger-soft);
  }
  .pob-head {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    color: var(--danger);
  }
  .pob-title {
    font-weight: 600;
    color: var(--text);
  }
  .pob-text,
  .pob-unlisted,
  .pob-empty {
    margin: 0;
    color: var(--text-dim);
    line-height: 1.45;
  }
  .pob-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .pob-ledger {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 12px;
    border-radius: var(--radius-m);
    border: 1px solid var(--border);
    background: var(--surface-2);
  }
  .pob-ledger.truncated {
    border-color: color-mix(in srgb, var(--warning) 45%, var(--border));
    background: var(--warning-soft);
  }
  .pob-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    color: var(--text);
  }
  .pob-summary {
    font-weight: 500;
  }
  .pob-reasons {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .pob-panel {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface);
  }
  .pob-controls {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .pob-search {
    flex: 1 1 180px;
    font-size: var(--fs-xs);
  }
  .pob-filter {
    flex: 0 1 180px;
    font-size: var(--fs-xs);
  }
  .pob-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
    max-block-size: 220px;
    overflow-y: auto;
  }
  .pob-entry {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 4px 6px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    min-width: 0;
  }
  .pob-path-btn {
    background: none;
    border: none;
    padding: 0;
    color: var(--accent-text);
    cursor: pointer;
    font-size: var(--fs-xs);
    text-align: start;
    min-width: 0;
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .pob-path-btn:hover {
    text-decoration: underline;
  }
  .pob-path {
    min-width: 0;
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .pob-more {
    padding: 2px 4px;
  }
  .grow {
    flex: 1;
  }
  .dim {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>