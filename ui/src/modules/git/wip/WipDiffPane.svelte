<script lang="ts">
  // The WIP panel's per-file diff (WipPanel): beside the file list when the
  // pane is wide, under it when narrow (WipPanel's container query). One slim
  // header names the file; what is used now and then is in its ⋯.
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
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { findInPage } from '../../../lib/findinpage.svelte';
  import { git } from '../../../lib/stores/git.svelte';
  import { buildIdeRoute } from '../gitQuickJump';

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

  /** One file: the header above speaks for it. An untracked folder keeps the viewer's own toolbar. */
  const single = $derived(diff?.files.length === 1 && !summaryOnly);
  let viewer = $state<ReturnType<typeof DiffViewer>>();
  const tools = $derived(single ? viewer?.tools() : undefined);
  function more(e: MouseEvent): void {
    const repoPath = git.allRepos.find((r) => r.id === repoId)?.path ?? git.repos.find((r) => r.id === repoId)?.path;
    const line = diff?.files[0]?.hunks[0]?.lines.find((l) => l.new_line != null)?.new_line;
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      ...(tools ? [
        { label: 'Find in diff', icon: 'search' as const, hint: '⌘F', action: () => findInPage.show() },
        ...tools.items(buildIdeRoute(repoPath, path, line)),
        { separator: true },
      ] : []),
      ...(onpickhunks && !summaryOnly ? [{ label: 'Pick hunks', title: 'Choose individual hunks to commit instead of including every file', action: onpickhunks }] : []),
      ...(shareable ? [{ label: 'Prepare this diff for an agent', icon: 'send' as const, action: () => void prepareDiff() }] : []),
      { label: 'Close diff', icon: 'x' as const, action: closeDiff },
    ], { align: 'end' });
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
  <div class="wp-diff-bar">
    {#if viewport.navDrawer || reviewing}
      <button type="button" class="btn ghost small wp-close" onclick={closeDiff} aria-label="Close diff and return to files"><Icon name="chevronLeft" size={14} />Files</button>
    {/if}
    <span class="wp-diff-path mono" class:dfile-head={!!diff?.files.length && !summaryOnly} title={path} dir="ltr">
      <span class="wp-diff-dir">{#if single && diff?.files[0].old_path}{diff.files[0].old_path} → {/if}{parts.dir ? `${parts.dir}/` : ''}</span><span class="wp-diff-name">{parts.name}</span>
    </span>
    {#if both}
      <div class="segmented wp-diff-side" role="group" aria-label="Diff side">
        <button class:active={!stagedView} aria-pressed={!stagedView} onclick={() => (stagedView = false)}>Unstaged</button>
        <button class:active={stagedView} aria-pressed={stagedView} onclick={() => (stagedView = true)}>Staged</button>
      </div>
    {/if}
    {#if tools && tools.split !== null}
      <div class="segmented" role="group" aria-label="Diff layout">
        <button class:active={!tools.split} aria-pressed={!tools.split} onclick={() => tools.setSplit(false)}>Unified</button>
        <button class:active={tools.split} aria-pressed={tools.split} onclick={() => tools.setSplit(true)}>Side by side</button>
      </div>
    {/if}
    <button type="button" class="icon-btn" aria-haspopup="menu" aria-label="Diff options" title="Find, wrap, whitespace, history and more" onclick={more}><Icon name="more" size={16} /></button>
  </div>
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
      <DiffViewer bind:this={viewer} bare={single} {diff} {repoId} {loadFile} {wip} canIgnoreWs stateKey="{repoId}:{stagedView ? 'staged' : 'worktree'}:{path}" />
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
  .wp-diff-bar {
    container: wp-diff-bar / inline-size;
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 8px;
    min-block-size: 38px;
    padding-block: 4px;
    padding-inline: 14px 8px;
    border-block-end: 1px solid var(--separator);
    flex: none;
    min-inline-size: 0;
  }
  /* Give way first in the folder, so two files of one folder stay apart. */
  .wp-diff-path { display: flex; flex: 1 1 120px; min-inline-size: 0; white-space: nowrap; font-size: var(--fs-s); }
  .wp-diff-dir { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: pre; }
  .wp-diff-name { flex: 0 0 auto; max-inline-size: 100%; overflow: hidden; text-overflow: ellipsis; }
  .wp-diff-bar > .segmented { flex: none; }
  /* Too narrow for one row: the side switch goes under the path, not ⋯. */
  @container wp-diff-bar (max-width: 520px) { .wp-diff-side { order: 1; } }
  .wp-diff-body { flex: 1; min-height: 0; overflow-y: auto; overscroll-behavior: contain; }
  .wp-summary { padding: 14px; overflow-wrap: anywhere; font-size: var(--fs-s); line-height: 1.5; }
  .wp-summary strong { color: var(--text); }
  .wp-summary p { color: var(--text-dim); margin-block: 4px 10px; }
  .wp-summary bdi { display: block; }
  .wp-diff-skel { padding: 10px; }
  .wp-diff-empty { padding: 8px 14px; font-size: var(--fs-s); color: var(--text-dim); }
  .wp-close { flex-shrink: 0; }
  /* An untracked folder's own toolbar (its files can be searched and folded). */
  .wp-diff :global(.diff-toolbar) { flex-wrap: wrap; gap: 6px; padding: 4px 8px; }
  @media (pointer: coarse) {
    .wp-diff-bar { padding-inline-start: 8px; }
    .wp-diff-bar > button, .wp-diff :global(.diff-toolbar .icon-btn) { min-block-size: 44px; min-inline-size: 44px; }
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
