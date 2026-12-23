<script lang="ts">
  // Build: a reviewable diff. Left, the changed files as a tree with +/- and
  // the person's "viewed" ticks (local, per item; a tick drops when the file
  // changes again). Right, the open file's patch
  // (GET /factory/items/{id}/diff?path=) in the shared DiffViewer. An honest
  // location line: "On branch X", or "In your checkout" when there is none.
  // While it is being built, the tasks and where each one is stand above.
  import { untrack } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import DiffViewer from '../../lib/diff/DiffViewer.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { loadErrorText } from '../../lib/loadError';
  import { latestOnly } from '../../lib/latest';
  import { shortenHomePath } from '../../lib/homePath';
  import { router } from '../../lib/router.svelte';
  import * as factoryApi from '../../lib/api/factory';
  import type { DiffResp, FactoryFileChange, FactoryItemDetail, FlowRunSnapshot } from '../../lib/api/types';
  import TaskList from './TaskList.svelte';
  import { isFinished } from './factoryModel';
  import { fileTree, patchToDiff, readViewed, viewedSig, writeViewed } from './factoryDiff';

  let { item, run = null, focus = null }: { item: FactoryItemDetail; run?: FlowRunSnapshot | null; focus?: string | null } = $props();
  const files = $derived(item.changes.files);
  /** Built, and still nothing to list: the daemon could not read the change. */
  const unread = $derived(!files.length && !!item.branch && !item.folder && item.stages.find((s) => s.stage === 'build')?.status === 'done');
  const building = $derived(!isFinished(item.state) && item.stage === 'build' && item.plan.tasks.length > 0);
  const tree = $derived(fileTree(files));
  // The page is keyed by item id, so the ticks are read once per item.
  let viewed = $state(untrack(() => readViewed(item.id)));
  let path = $state<string | null>(null);
  const current = $derived(path ?? (focus && files.some((f) => f.path === focus) ? focus : (files[0]?.path ?? null)));
  const change = $derived(files.find((f) => f.path === current) ?? null);

  let diff = $state.raw<DiffResp | null>(null);
  let error = $state<string | null>(null);
  let loading = $state(false);
  const seq = latestOnly();
  async function load(c: FactoryFileChange): Promise<void> {
    const t = seq.begin();
    loading = true;
    error = null;
    try {
      const r = await factoryApi.getFactoryDiff(item.id, c.path, t.signal);
      if (!t.current) return;
      diff = patchToDiff(r.patch ?? '', c);
    } catch (e) {
      if (t.current) error = loadErrorText(e);
    } finally {
      if (t.current) loading = false;
    }
  }
  // Reload when the open file or its counts change (a new edit to it).
  const loadKey = $derived(change ? viewedSig(change) : null);
  $effect(() => {
    void loadKey;
    const c = change;
    if (c) void load(c);
    else diff = null;
  });

  function toggleViewed(f: FactoryFileChange): void {
    const next = new Set(viewed);
    const sig = viewedSig(f);
    if (next.has(sig)) next.delete(sig);
    else next.add(sig);
    viewed = next;
    writeViewed(item.id, next);
  }
  const viewedCount = $derived(files.filter((f) => viewed.has(viewedSig(f))).length);
</script>

<div class="build" data-testid="view-build">
  <div class="where">
    <span>
      {#if item.folder}In <code class="mono" dir="ltr">{shortenHomePath(item.folder)}</code>, changed directly (not in Git){:else if item.branch}On branch <code class="mono" dir="ltr">{item.branch}</code>{:else}In your checkout{/if}
      {#if item.changes.base}<span class="dim">{' · '}compared with <code class="mono" dir="ltr">{item.changes.base}</code></span>{/if}
    </span>
    <span class="where-actions">
      {#if item.branch && !item.folder}<button type="button" class="btn small ghost" onclick={() => item.branch && void copyWithToast(item.branch, 'Branch name')}>Copy branch name</button>{/if}
      {#if item.repo_id}<button type="button" class="btn small ghost" onclick={() => router.go('ide')}>Open in IDE</button>{/if}
    </span>
  </div>
  {#if building}<TaskList {item} {run} brief />{/if}
  {#if !files.length}
    <p class="dim" data-testid="build-empty">{#if item.changes.missing}Otto can’t list the changed files of this run. {item.changes.missing}.{:else if unread}Otto can’t list the changed files of this run. Its work is on branch <code class="mono" dir="ltr">{item.branch}</code>.{:else}No files changed yet.{/if}</p>
  {:else}
    <div class="split">
      <nav class="tree" aria-label="Changed files">
        <div class="tree-head">{viewedCount} of {files.length} viewed · <span class="add">+{item.changes.additions}</span> <span class="del">−{item.changes.deletions}</span></div>
        <ul>
          {#each tree as r (r.kind + r.path)}
            {#if r.kind === 'dir'}
              <li class="dir" style:padding-inline-start="{r.depth * 12 + 4}px"><Icon name="folder" size={12} /><span class="ellipsis" dir="ltr">{r.name}</span></li>
            {:else if r.change}
              {@const f = r.change}
              {@const seen = viewed.has(viewedSig(f))}
              <li class="file" class:open={f.path === current} style:padding-inline-start="{r.depth * 12 + 4}px">
                <button type="button" class="tick" aria-pressed={seen} aria-label="{seen ? 'Viewed' : 'Mark as viewed'}: {f.path}" title={seen ? 'Viewed' : 'Mark as viewed'} onclick={() => toggleViewed(f)}>
                  {#if seen}<Icon name="check" size={12} />{/if}
                </button>
                <button type="button" class="fname" aria-current={f.path === current ? 'true' : undefined} data-testid="tree-file" title={f.path} onclick={() => (path = f.path)}>
                  <span class="ellipsis" dir="ltr">{r.name}</span>
                  <span class="add">+{f.additions}</span><span class="del">−{f.deletions}</span>
                </button>
              </li>
            {/if}
          {/each}
        </ul>
      </nav>
      <div class="patch" data-testid="build-patch">
        <LoadState what="this file’s change" {loading} {error} empty={!diff} onretry={() => change && void load(change)}>
          {#if diff}<DiffViewer {diff} stateKey="factory:{item.id}:{current}" />{/if}
        </LoadState>
      </div>
    </div>
  {/if}
</div>

<style>
  .build { display: flex; flex-direction: column; gap: var(--sp-5); min-inline-size: 0; container: build / inline-size; }
  /* Beside the agents the column is narrow: its tools go on a second line. */
  .patch :global(.diff-toolbar) { flex-wrap: wrap; }
  .where { display: flex; flex-wrap: wrap; gap: var(--sp-4); align-items: center; justify-content: space-between; font-size: var(--fs-m); }
  .where-actions { display: flex; gap: var(--sp-2); }
  .dim { color: var(--text-dim); }
  .split { display: grid; grid-template-columns: 240px minmax(0, 1fr); gap: var(--sp-5); min-inline-size: 0; }
  .tree { border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); padding-block: var(--sp-3); align-self: start; max-block-size: 70vh; overflow: auto; }
  .tree-head { font-size: var(--fs-xs); color: var(--text-dim); padding: 0 var(--sp-4) var(--sp-3); }
  .tree ul { list-style: none; margin: 0; padding: 0; font-size: var(--fs-s); }
  .dir { display: flex; gap: var(--sp-2); align-items: center; color: var(--text-dim); padding-block: var(--sp-1); min-inline-size: 0; }
  .file { display: flex; align-items: center; gap: var(--sp-2); min-inline-size: 0; padding-inline-end: var(--sp-3); }
  .file.open { background: var(--accent-soft); }
  .tick { flex: none; inline-size: 16px; block-size: 16px; display: inline-flex; align-items: center; justify-content: center; border: 1px solid var(--border-strong); border-radius: var(--radius-s); background: var(--bg); color: var(--success); padding: 0; cursor: pointer; }
  .tick:focus-visible, .fname:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 1px; }
  .fname { flex: 1; min-inline-size: 0; display: flex; gap: var(--sp-3); align-items: center; border: 0; background: none; color: var(--text); font: inherit; text-align: start; padding-block: var(--sp-2); cursor: pointer; }
  .fname .ellipsis { flex: 1; }
  .add { color: var(--success); font-variant-numeric: tabular-nums; }
  .del { color: var(--danger); font-variant-numeric: tabular-nums; }
  .patch { min-inline-size: 0; }
  @container build (max-width: 860px) {
    .split { grid-template-columns: minmax(0, 1fr); }
  }
</style>
