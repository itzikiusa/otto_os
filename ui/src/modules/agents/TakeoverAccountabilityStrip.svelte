<script lang="ts">
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { rel } from '../../lib/stores/now.svelte';
  import {
    formatAccountabilityBrief,
    takeoverAccountability,
    type TakeoverSnapshot,
  } from '../../lib/stores/takeoverAccountability.svelte';

  interface Props {
    sessionId: string;
    mode?: 'active' | 'pre-handoff';
    onhandover?: () => void;
    readonly?: boolean;
  }
  let { sessionId, mode = 'active', onhandover, readonly = false }: Props = $props();

  const snapshot: TakeoverSnapshot | null = $derived(
    mode === 'pre-handoff'
      ? takeoverAccountability.preview(sessionId, { reason: 'handover' })
      : takeoverAccountability.forSession(sessionId),
  );
  let expanded = $state(false);
  const showDetails = $derived(mode === 'pre-handoff' || expanded);
</script>

{#if snapshot}
  <section
    class="acct-strip"
    class:pre={mode === 'pre-handoff'}
    aria-label={mode === 'pre-handoff' ? 'Pre-handoff accountability summary' : 'Unfinished work accountability'}
    data-testid={mode === 'pre-handoff' ? 'handoff-accountability' : 'takeover-accountability'}
  >
    <div class="acct-head">
      <span class="acct-lead">
        <Icon name="hand" size={13} />
        {#if mode === 'pre-handoff'}
          <strong>Before handoff</strong>
          <span class="acct-meta">Commands are not restarted automatically</span>
        {:else}
          <strong>Taken over by {snapshot.actor}</strong>
          <span class="acct-meta">{rel(snapshot.takenOverAt)} · Commands not auto-restarted</span>
        {/if}
      </span>
      <span class="acct-counts">
        {#if snapshot.outstandingRequests.length > 0}
          <Badge tone="warn" label="{snapshot.outstandingRequests.length} pending" />
        {/if}
        {#if snapshot.modifiedFiles.length > 0}
          <Badge tone="ok" label="{snapshot.modifiedFiles.length} modified" />
        {/if}
        {#if snapshot.unappliedSuggestions.length > 0}
          <Badge tone="info" label="{snapshot.unappliedSuggestions.length} unapplied" />
        {/if}
        {#if !snapshot.evidenceAvailable}
          <Badge tone="neutral" label="History not loaded" />
        {/if}
      </span>
      {#if mode === 'active'}
        <span class="acct-actions">
          <button
            type="button"
            class="btn small ghost"
            aria-expanded={expanded}
            onclick={() => (expanded = !expanded)}
          >{expanded ? 'Hide details' : 'Details'}</button>
          {#if onhandover && !readonly}
            <button type="button" class="btn small" onclick={onhandover}>Hand over…</button>
          {/if}
          <button
            type="button"
            class="btn small ghost"
            onclick={() => void copyWithToast(formatAccountabilityBrief(snapshot), 'accountability summary')}
          >Copy</button>
          {#if !readonly}
            <button
              type="button"
              class="btn small ghost"
              onclick={() => takeoverAccountability.resolve(sessionId)}
            >Mark resolved</button>
          {/if}
        </span>
      {/if}
    </div>

    {#if showDetails}
      <div class="acct-body">
        {#if snapshot.inFlightSummary && mode === 'active'}
          <p class="acct-row"><strong>In flight:</strong> <span dir="auto">{snapshot.inFlightSummary}</span></p>
        {/if}
        <div class="acct-grid">
          <div class="acct-col">
            <div class="acct-label">Outstanding requests</div>
            {#if snapshot.outstandingRequests.length > 0}
              <ul>
                {#each snapshot.outstandingRequests as req}
                  <li dir="auto">{req}</li>
                {/each}
              </ul>
            {:else}
              <p class="acct-empty">None recorded</p>
            {/if}
          </div>

          <div class="acct-col">
            <div class="acct-label">Last confirmed command</div>
            {#if snapshot.lastConfirmedCommand}
              <code class="acct-cmd" dir="ltr">{snapshot.lastConfirmedCommand.summary}</code>
              <p class="acct-note">Not restarted automatically.</p>
            {:else if !snapshot.evidenceAvailable}
              <p class="acct-empty" data-testid="acct-command-unavailable">History not loaded — command record unavailable</p>
            {:else}
              <p class="acct-empty">None recorded</p>
            {/if}
          </div>

          <div class="acct-col">
            <div class="acct-label">Actual modified files</div>
            {#if snapshot.modifiedFiles.length > 0}
              <ul>
                {#each snapshot.modifiedFiles as file (file.path)}
                  <li class="mono" dir="ltr">{file.path}</li>
                {/each}
              </ul>
            {:else if !snapshot.evidenceAvailable}
              <p class="acct-empty" data-testid="acct-files-unavailable">{snapshot.evidenceUnavailableReason ?? 'History not loaded — file changes unavailable'}</p>
            {:else}
              <p class="acct-empty">No applied file changes recorded</p>
            {/if}
          </div>

          {#if snapshot.unappliedSuggestions.length > 0}
            <div class="acct-col">
              <div class="acct-label">Unapplied suggestions</div>
              <ul>
                {#each snapshot.unappliedSuggestions as item}
                  <li>
                    <span class="mono" dir="ltr">{item.path}</span>
                    {#if item.reason}<span class="acct-reason"> — {item.reason}</span>{/if}
                  </li>
                {/each}
              </ul>
            </div>
          {/if}
        </div>
      </div>
    {/if}
  </section>
{/if}

<style>
  .acct-strip {
    padding-block: var(--sp-2);
    padding-inline: var(--sp-3);
    background: var(--warning-soft);
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-s);
    color: var(--text);
  }
  .acct-strip.pre {
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    margin-block: var(--sp-2);
  }
  .acct-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
  }
  .acct-lead {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    min-inline-size: 0;
  }
  .acct-meta,
  .acct-note,
  .acct-empty,
  .acct-reason {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .acct-counts,
  .acct-actions {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-1);
  }
  .acct-actions {
    margin-inline-start: auto;
  }
  .acct-body {
    margin-block-start: var(--sp-2);
    padding-block-start: var(--sp-2);
    border-block-start: 1px solid var(--separator);
  }
  .acct-row {
    margin-block: 0 var(--sp-2);
    margin-inline: 0;
  }
  .acct-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 180px), 1fr));
    gap: var(--sp-2);
  }
  .acct-col {
    min-inline-size: 0;
  }
  .acct-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    margin-block-end: var(--sp-1);
  }
  .acct-cmd {
    display: block;
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    padding: var(--sp-1) var(--sp-2);
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    overflow-wrap: anywhere;
  }
  ul {
    margin: 0;
    padding-inline-start: var(--sp-4);
    font-size: var(--fs-xs);
    overflow-wrap: anywhere;
  }
  li {
    margin-block-end: var(--sp-1);
  }
  .acct-note,
  .acct-empty {
    margin-block: var(--sp-1) 0;
    margin-inline: 0;
  }
</style>
