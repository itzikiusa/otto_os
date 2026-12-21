<script lang="ts">
  // Surfaces unpublished local PR draft notes whose line anchor moved, became
  // ambiguous (repeated lines / moved file), or became outdated after a PR push
  // or rebase (OT-14.16). Drafts stay strictly local until explicitly posted.
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import {
    fromNoteSide,
    noteLineNumber,
    type AnchorCandidate,
    type ReanchoredNote,
    type UnpublishedPrNote,
  } from './prNoteAnchors';

  interface Props {
    items: readonly ReanchoredNote[];
    onconfirm: (note: UnpublishedPrNote, candidate: AnchorCandidate) => void;
    onopen: (note: UnpublishedPrNote, candidate: AnchorCandidate) => void;
    onjump: (path: string, line: number | null, side: 'old' | 'new') => void;
    ondiscard: (note: UnpublishedPrNote) => void;
  }
  let { items, onconfirm, onopen, onjump, ondiscard }: Props = $props();

  const actionable = $derived(items.filter((x) => x.status !== 'exact'));
  let expanded = $state(true);

  const toneOf = (s: ReanchoredNote['status']): 'warn' | 'bad' | 'info' =>
    s === 'outdated' ? 'bad' : s === 'ambiguous' ? 'warn' : 'info';

  const labelOf = (s: ReanchoredNote['status']): string =>
    s === 'outdated'
      ? 'Outdated'
      : s === 'ambiguous'
        ? 'Confirm anchor'
        : s === 'pending_verification'
          ? 'Pending verification'
          : 'Moved';

  function shortSha(sha: string | null | undefined): string {
    return sha ? sha.slice(0, 7) : '—';
  }
</script>

{#if actionable.length > 0}
  <section class="pnb" aria-label="Unpublished review notes needing re-anchoring" data-testid="pr-draft-notes-banner">
    <header class="pnb-head">
      <Icon name="warning" size={14} />
      <span class="pnb-title">
        {actionable.length} unpublished {actionable.length === 1 ? 'note' : 'notes'} kept locally after head update
      </span>
      <span class="grow"></span>
      <button type="button" class="btn small ghost" aria-expanded={expanded} onclick={() => (expanded = !expanded)}>
        {expanded ? 'Hide' : 'Review'}
      </button>
    </header>

    {#if expanded}
      <div class="pnb-list">
        {#each actionable as item (item.note.id)}
          {@const origLine = noteLineNumber(item.note)}
          <article class="pnb-item" data-status={item.status}>
            <div class="pnb-row">
              <Badge tone={toneOf(item.status)} label={labelOf(item.status)} />
              <span class="mono pnb-loc" dir="ltr">
                {item.note.path}{#if origLine !== null}:{origLine}{/if}
                <span class="pnb-side">({item.note.side})</span>
              </span>
              {#if item.note.head_sha}
                <span class="pnb-sha mono dim" title="Reviewed revision {item.note.head_sha}">
                  from {shortSha(item.note.head_sha)}{#if item.evaluatedHead && item.headChanged} → {shortSha(item.evaluatedHead)}{/if}
                </span>
              {/if}
              <span class="grow"></span>
              <button
                type="button"
                class="btn small ghost"
                title="Copy unpublished draft text"
                onclick={() => void copyWithToast(item.note.body, 'Draft note')}
              ><Icon name="copy" size={12} /> Copy</button>
              <button
                type="button"
                class="btn small ghost"
                title="Discard this local draft note"
                onclick={() => ondiscard(item.note)}
              >Discard</button>
            </div>

            <p class="pnb-reason">{item.reason}</p>
            <p class="pnb-body" dir="auto">{item.note.body}</p>

            <div class="pnb-ctx-grid">
              <div class="pnb-ctx">
                <div class="pnb-ctx-label">Original context ({item.note.side}{origLine !== null ? ` · line ${origLine}` : ''})</div>
                <pre class="pnb-code mono" dir="ltr">{#each item.note.context_before as l, idx (idx)}  {l}
{/each}> {item.note.line_text}{#each item.note.context_after as l, idx (idx)}
  {l}{/each}</pre>
              </div>

              {#if item.status === 'pending_verification'}
                <div class="pnb-ctx">
                  <div class="pnb-ctx-label">Updated patch not loaded yet</div>
                  <p class="pnb-reason">Open {item.pendingPath ?? item.note.path} to load the updated patch and verify whether the line moved, repeated, or was removed.</p>
                  <div class="pnb-actions">
                    <button
                      type="button"
                      class="btn small primary"
                      onclick={() => onjump(item.pendingPath ?? item.note.path, null, fromNoteSide(item.note.side))}
                    >Load file to verify</button>
                  </div>
                </div>
              {:else if item.status === 'moved' && item.target}
                {@const tLine = noteLineNumber(item.target)}
                <div class="pnb-ctx">
                  <div class="pnb-ctx-label">New context ({item.target.path}{tLine !== null ? `:${tLine}` : ''} · {item.target.side})</div>
                  <pre class="pnb-code mono" dir="ltr">{#each item.target.context_before as l, idx (idx)}  {l}
{/each}> {item.target.line_text}{#each item.target.context_after as l, idx (idx)}
  {l}{/each}</pre>
                  <div class="pnb-actions">
                    <button type="button" class="btn small primary" onclick={() => onopen(item.note, item.target!)}>
                      Re-anchor &amp; open
                    </button>
                    <button type="button" class="btn small ghost" onclick={() => onconfirm(item.note, item.target!)}>
                      Confirm anchor
                    </button>
                    <button
                      type="button"
                      class="btn small ghost"
                      onclick={() => onjump(item.target!.path, tLine, fromNoteSide(item.target!.side))}
                    >Jump</button>
                  </div>
                </div>
              {:else if item.status === 'ambiguous' && item.candidates.length > 0}
                <div class="pnb-cands">
                  <div class="pnb-ctx-label">Choose the matching line (confirmation required)</div>
                  {#each item.candidates as cand, ci (cand.path + ':' + cand.side + ':' + (cand.new_line ?? cand.old_line ?? ci))}
                    {@const cLine = noteLineNumber(cand)}
                    <div class="pnb-cand">
                      <div class="pnb-cand-head">
                        <span class="mono pnb-loc" dir="ltr">{cand.path}{#if cLine !== null}:{cLine}{/if} ({cand.side})</span>
                        <span class="grow"></span>
                        <button
                          type="button"
                          class="btn small ghost"
                          onclick={() => onjump(cand.path, cLine, fromNoteSide(cand.side))}
                        >Inspect</button>
                        <button
                          type="button"
                          class="btn small primary"
                          onclick={() => onopen(item.note, cand)}
                        >Confirm this line</button>
                      </div>
                      <pre class="pnb-code mono" dir="ltr">{#each cand.context_before as l, idx (idx)}  {l}
{/each}> {cand.line_text}{#each cand.context_after as l, idx (idx)}
  {l}{/each}</pre>
                    </div>
                  {/each}
                </div>
              {/if}
            </div>
          </article>
        {/each}
      </div>
    {/if}
  </section>
{/if}

<style>
  .pnb {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    padding: var(--sp-4) var(--sp-5);
    border: 1px solid color-mix(in srgb, var(--warning) 45%, var(--border));
    border-radius: var(--radius-m);
    background: var(--warning-soft);
    font-size: var(--fs-s);
  }
  .pnb-head {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    color: var(--warning);
  }
  .pnb-title {
    font-weight: 600;
    color: var(--text);
  }
  .pnb-list {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .pnb-item {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    padding: var(--sp-4);
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface);
  }
  .pnb-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-3);
  }
  .pnb-loc {
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .pnb-side,
  .pnb-sha {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .pnb-reason {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .pnb-body {
    margin: 0;
    padding: var(--sp-3) var(--sp-4);
    border-inline-start: 2px solid var(--border-strong);
    background: var(--surface-2);
    border-radius: var(--radius-s);
    white-space: pre-wrap;
    color: var(--text);
  }
  .pnb-ctx-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
    gap: var(--sp-4);
  }
  .pnb-ctx,
  .pnb-cands,
  .pnb-cand {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    min-width: 0;
  }
  .pnb-cand {
    padding: var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
  }
  .pnb-cand-head {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-2);
  }
  .pnb-ctx-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .pnb-code {
    margin: 0;
    padding: var(--sp-2) var(--sp-3);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    border: 1px solid var(--border);
    font-size: var(--fs-xs);
    line-height: 1.45;
    overflow-x: auto;
    color: var(--text);
  }
  .pnb-actions {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-2);
  }
  .dim {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
