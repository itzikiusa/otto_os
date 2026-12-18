<script lang="ts">
  // The WIP panel's per-file diff (WipPanel): beside the file list when the
  // pane is wide, under it when narrow (WipPanel's container query).
  import type { ComponentProps } from 'svelte';
  import { formatNumber } from '../../../lib/intlCache';
  import { on } from 'svelte/events';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { backCloses } from '../../../lib/backCloses';
  import type { DiffResp } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import Skeleton from '../../../lib/components/Skeleton.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import WipReviewBar from './WipReviewBar.svelte';
  import DiffViewer from '../DiffViewer.svelte';
  import { splitPath } from './wipTree';
  import { api } from '../../../lib/api/client';
  import { diffFile, diffSource } from '../../../lib/agentHandoff';
  import { localWs } from '../../../lib/diff/diff-load';

  interface Props {
    review?: ComponentProps<typeof WipReviewBar>;
    path: string;
    sourceUrl: string;
    id: string;
    /** Staged and unstaged edits both exist: pick the side the hunk actions use. */
    both: boolean;
    stagedView: boolean;
    diff: DiffResp | null;
    loading: boolean;
    error: string | null;
    refreshError?: string | null;
    repoId: string;
    loadFile: ComponentProps<typeof DiffViewer>['loadFile'];
    wip: ComponentProps<typeof DiffViewer>['wip'];
    onretry: () => void;
    onclose: () => void;
    /** Every change only virtually included (no hunk tools yet): leave them
     *  all out so single hunks can be staged. */
    onpickhunks?: () => void;
  }
  let { review, path, sourceUrl, id, both, stagedView = $bindable(), diff, loading, error, refreshError = null, repoId, loadFile, wip, onretry, onclose, onpickhunks }: Props = $props();
  const reviewing = $derived(!!review);
  const parts = $derived(splitPath(path));
  // A path-scoped preview which exceeded the raw capture ceiling cannot
  // supply any mutation fingerprint. Don't retry it with "Load anyway".
  const summaryOnly = $derived(diff?.truncated && diff.files.length > 0 &&
    diff.files.every(file => file.hunks_omitted && !file.hunks.length && !file.fingerprint));
  $effect(() => localWs.on(onretry)); // "Hide whitespace changes" re-reads the diff

  const shareable = $derived(!loading && !error && !refreshError && diffFile(diff, path));
  async function prepareDiff() {
    const file = shareable;
    if (!file) return;
    const url = sourceUrl;
    const { openHandoff } = await import('../../../lib/openHandoff');
    openHandoff(diffSource(file, url,
      () => !!reader?.isConnected && sourceUrl === url && !!shareable && shareable.fingerprint === file.fingerprint,
      signal => api.get<DiffResp>(url, signal, { noDedupe: true })));
  }

  // Phone reading uses this same pane. Back returns to the initiating file
  // without dismissing Changes or clearing the draft under it.
  let reader: HTMLElement;
  function closeDiff(): void {
    const panel = reader.closest('.wip-panel');
    const original = panel?.querySelector<HTMLElement>('.wp-name[aria-expanded="true"]');
    const key = original?.dataset.wpNav;
    onclose();
    // Wait for the hidden list to be laid out. A live status refresh may
    // have replaced the initiating row before the next paint.
    if (panel && key) requestAnimationFrame(() => {
      if (!panel.isConnected || panel.querySelector('.wp-diff')) return;
      const row = original?.isConnected ? original : panel.querySelector<HTMLElement>(`[data-wp-nav="${CSS.escape(key)}"]`);
      row?.focus();
    });
  }
  $effect(() => {
    if (!viewport.navDrawer && !reviewing) return;
    reader.focus({ preventScroll: true });
    function key(e: KeyboardEvent): void {
      if (e.key !== 'Escape' || e.defaultPrevented || e.isComposing) return;
      e.preventDefault();
      closeDiff();
    }
    // Run after nested controls have had a chance to consume Escape.
    const unlisten = on(reader, 'keydown', key);
    const release = backCloses(closeDiff);
    return () => {
      unlisten();
      release();
    };
  });
</script>

<div class="wp-diff" {id} bind:this={reader} role="region" aria-label="Changes in {path}" tabindex="-1">
  {#if review}<WipReviewBar {...review} />{/if}
  {#snippet toolbarLead()}
    <div class="wp-diff-head" class:reading={viewport.navDrawer || reviewing}>
      {#if both}
        <div class="segmented wp-target" role="group" aria-label="Diff side">
          <button class:active={!stagedView} aria-pressed={!stagedView} onclick={() => (stagedView = false)}>Unstaged</button>
          <button class:active={stagedView} aria-pressed={stagedView} onclick={() => (stagedView = true)}>Staged</button>
        </div>
      {/if}
      {#if shareable}
        <button class="icon-btn" onclick={prepareDiff} title="Prepare this diff for an agent" aria-label="Prepare this diff for an agent"><Icon name="send" size={14} /></button>
      {/if}
      {#if onpickhunks && !summaryOnly}
        <button type="button" class="btn small ghost" title="Choose individual hunks to commit instead of including every file" onclick={onpickhunks}>Pick hunks</button>
      {/if}
      {#if viewport.navDrawer || reviewing}
        <button type="button" class="btn ghost small wp-close" onclick={closeDiff} aria-label="Close diff and return to files"><Icon name="chevronLeft" size={14} />Files</button>
      {:else}
        <button class="icon-btn wp-close" onclick={closeDiff} title="Close diff" aria-label="Close diff"><Icon name="x" size={14} /></button>
      {/if}
    </div>
  {/snippet}
  {#if !diff?.files.length || summaryOnly}
    <div class="wp-diff-caption">
      <Icon name="file" size={12} />
      <span class="wp-diff-path" title={path} dir="ltr"><strong>{parts.name}</strong>{#if parts.dir}<span class="wp-diff-dir">{parts.dir}</span>{/if}</span>
      <span class="grow"></span>
      {@render toolbarLead()}
    </div>
  {/if}
  {#if refreshError}
    <div class="wp-diff-stale" use:announceShown={{ text: `Couldn’t refresh this diff: ${refreshError}`, assertive: false }}>
      <Icon name="warning" size={12} />
      <span title={refreshError}>Couldn’t refresh this diff</span>
      <span class="grow"></span>
      <button type="button" class="btn small ghost" onclick={onretry}>Retry</button><!-- ui-guards: allow -->
    </div>
  {/if}
  <div class="wp-diff-body">
    {#if loading && !diff}
      <div class="wp-diff-skel"><Skeleton rows={5} height={20} /></div>
    {:else if diff && summaryOnly}
      <section class="wp-summary" aria-label="Read-only change summary">
        <strong use:announceShown={'This patch is too large to preview.'}>This patch is too large to preview.</strong>
        <p>Only the change counts are available. Review the full diff outside Otto before committing.</p>
        {#each diff.files as file}
          <div>
            {#if diff.files.length > 1}<bdi dir="ltr">{file.path}</bdi>{/if}
            {#if file.is_binary}Binary file
            {:else}{file.added != null ? formatNumber(file.added) : '—'} added · {file.deleted != null ? formatNumber(file.deleted) : '—'} deleted{/if}
          </div>
        {/each}
      </section>
    {:else if diff && diff.files.length > 0}
      <DiffViewer {toolbarLead} {diff} {repoId} {loadFile} {wip} canIgnoreWs stateKey="{repoId}:{stagedView ? 'staged' : 'worktree'}:{path}" />
    {:else if error}
      <LoadState variant="compact" what="this file’s diff" {error} empty {onretry} />
    {:else}
      <div class="wp-diff-empty">
        {#if localWs.get()}Only whitespace changed. <button type="button" class="btn small ghost" onclick={() => localWs.set(false)}>Show whitespace changes</button>
        {:else}No textual diff for this file.{/if}
      </div>
    {/if}
  </div>
</div>

<style>
  .wp-diff {
    flex: 1;
    min-height: 0;
    min-width: 0;
    display: flex;
    flex-direction: column;
    border-block-start: 1px solid var(--border);
  }
  .wp-diff-head,
  .wp-diff-caption {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .wp-diff-caption {
    min-height: 36px;
    padding-block: 4px;
    padding-inline: 12px 8px;
    background: var(--surface-2);
    border-block-end: 1px solid var(--border);
    flex-shrink: 0;
    min-width: 0;
  }
  .wp-diff-caption > :global(svg) {
    flex-shrink: 0;
    color: var(--text-dim);
  }
  .wp-diff-path {
    display: flex;
    align-items: baseline;
    gap: 8px;
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
    font-size: var(--fs-m);
    unicode-bidi: isolate;
  }
  .wp-diff-path > strong { font-weight: 600; flex-shrink: 0; }
  .wp-diff-dir { min-width: 0; overflow: hidden; text-overflow: ellipsis; font-size: var(--fs-s); color: var(--text-dim); }
  .wp-diff-body { flex: 1; min-height: 0; overflow-y: auto; overscroll-behavior: contain; }
  .wp-summary { padding: 14px; overflow-wrap: anywhere; font-size: var(--fs-s); line-height: 1.5; }
  .wp-summary strong { color: var(--text); }
  .wp-summary p { color: var(--text-dim); margin-block: 4px 10px; }
  .wp-summary bdi { display: block; }
  .wp-diff-skel { padding: 10px; }
  .wp-diff-empty { padding: 8px 14px; font-size: var(--fs-s); color: var(--text-dim); }
  .wp-target > button { height: 20px; padding: 0 6px; font-size: var(--fs-xs); }
  .wp-close { flex-shrink: 0; }
  .wp-diff-head.reading { display: contents; }
  .reading .wp-close { order: -1; }
  /* Loaded files already have a filename and counts. Keep the controls in
     their toolbar so the code starts one row higher. */
  .wp-diff :global(.diff-toolbar) {
    flex-wrap: wrap;
    gap: 6px;
    padding: 4px 8px;
    background: var(--surface-2);
    border-block-end: 1px solid var(--separator);
  }
  .wp-diff :global(.diff-toolbar > .grow),
  .wp-diff :global(.diff-stats:empty) { display: none; }
  .wp-diff :global(.toolbar-search-wrap) { flex: 1 1 120px; min-inline-size: 112px; }
  .wp-diff :global(.toolbar-search) { inline-size: 100%; }
  @media (pointer: coarse) {
    .wp-diff-head :global(button),
    .wp-diff :global(.diff-toolbar .icon-btn) { min-block-size: 44px; min-inline-size: 44px; }
    .wp-diff :global(.toolbar-search) {
      block-size: 44px;
      font-size: 16px; /* ui-guards: allow — avoid focus zoom on iOS */
    }
  }
  .wp-diff-stale {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-block: 4px;
    padding-inline: 12px 8px;
    background: var(--warning-soft);
    color: var(--text);
    font-size: var(--fs-s);
    border-block-end: 1px solid var(--border);
  }
  .wp-diff-stale > :global(svg) {
    color: var(--warning);
    flex-shrink: 0;
  }
  .grow { flex: 1; }
</style>
