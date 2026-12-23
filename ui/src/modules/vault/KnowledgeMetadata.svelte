<script lang="ts">
  import Badge from '../../lib/components/Badge.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { openExternal } from '../../lib/external';
  import { nowMinute, rel } from '../../lib/stores/now.svelte';
  import { okfMetadata } from './okfMetadata';
  import { vault } from './vault.svelte';

  /** Status values are raw frontmatter words ("stable"): sentence-case them. */
  const cap = (v: string): string => (v ? v[0].toUpperCase() + v.slice(1) : v);
  let { frontmatter }: { frontmatter: unknown } = $props();
  const meta = $derived(okfMetadata(frontmatter, nowMinute()));

  function openSource(resource: string): void {
    const r = resource.trim();
    if (!r) return;
    if (/^https?:\/\//i.test(r)) {
      void openExternal(r);
    } else if (/\.md$/i.test(r)) {
      void vault.open(r);
    } else {
      void copyWithToast(r, 'source');
    }
  }
</script>

<div class="knowledge" aria-label="Knowledge provenance">
  <div class="badges">
    <Badge tone="neutral" label={meta.tier} />
    <Badge tone={meta.status === 'deprecated' || meta.status === 'archived' ? 'warn' : 'info'} label={cap(meta.status)} />
    {#if meta.stale}<Badge tone="warn" label="Stale" />{/if}
  </div>
  {#if meta.generatedAt}<p>Content updated <time datetime={meta.generatedAt} title={meta.generatedAt}>{rel(meta.generatedAt, { long: true }) || meta.generatedAt}</time>{#if meta.generatedBy}{' by '}{meta.generatedBy}{/if}</p>{/if}
  {#if meta.staleAt}<p class:warning={meta.stale || meta.invalidDeadline} title={meta.staleAt}>{#if meta.invalidDeadline}Stale-after date “{meta.staleAt}” isn’t a valid timestamp{:else}{meta.stale ? 'Went stale' : 'Goes stale'} {rel(meta.staleAt, { long: true })}{/if}</p>{/if}
  {#if meta.changedSinceVerification}<p class="warning">Content changed after the latest recorded verification.</p>{/if}
  {#each meta.verified as event, i (i)}<p>Verified by {event.by} · <time datetime={event.at} title={event.at}>{rel(event.at, { long: true })}</time></p>{/each}
  {#if meta.sources.length}
    <details><summary>Sources ({meta.sources.length})</summary>
      {#each meta.sources as source, i (i)}
        <button type="button" class="source" title={source.resource || source.title || 'Copy source'} onclick={() => openSource(source.resource || source.title || '')}>
          <strong>{source.title || source.id || 'Source'}</strong>
          {#if source.resource}<div class="src-res">{source.resource}</div>{/if}
          {#if source.author || source.modified}<small>{source.author} {source.modified}</small>{/if}
        </button>
      {/each}
    </details>
  {/if}
  <p class="hint">Verification is declared in this note; it is not an authenticated approval.</p>
  {#if meta.attestedComputation}<p class="hint">Computation definition only. Otto has not run or attested this computation.</p>{/if}
</div>

<style>
  .knowledge { padding: 4px 8px; font-size: var(--fs-xs); overflow-wrap: anywhere; }
  .badges { display: flex; flex-wrap: wrap; gap: 4px; }
  p { margin: 6px 0; } .hint, small { color: var(--text-dim); }
  .warning { color: var(--warning); } summary { cursor: pointer; }
  .source {
    display: block; width: 100%; text-align: start; background: none; border: none;
    border-inline-start: 2px solid var(--border); padding: 4px 6px; margin-block: 6px;
    border-radius: 0 var(--radius-s) var(--radius-s) 0; color: var(--text); font: inherit; cursor: pointer;
  }
  .source:hover { background: var(--hover); border-inline-start-color: var(--accent-line); }
  .src-res { color: var(--accent-text); font-family: var(--font-mono); }
</style>
