<script lang="ts">
  // Build: a reviewable diff. Left, the changed files as a tree with +/- and
  // the person's "viewed" ticks (local, per item; a tick drops when the file
  // changes again). Right, the open file's patch
  // (GET /factory/items/{id}/diff?path=) in the shared DiffViewer. An honest
  // location line: "On branch X", or "In your checkout" when there is none.
  // While it is being built, the tasks and where each one is stand above. A
  // run over several repositories lists them all, each with its state; what a
  // task is still writing stands apart from the branch's files, marked so.
  // A mockup or picture opens as what it looks like; its diff is one click away.
  import { tick, untrack } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import DiffViewer from '../../lib/diff/DiffViewer.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { loadErrorText } from '../../lib/loadError';
  import { latestOnly } from '../../lib/latest';
  import { scrollBehavior } from '../../lib/motion';
  import { shortenHomePath } from '../../lib/homePath';
  import { plural } from '../../lib/plural';
  import { router } from '../../lib/router.svelte';
  import * as factoryApi from '../../lib/api/factory';
  import type { DiffResp, FactoryFileChange, FactoryItemDetail, FlowRunSnapshot } from '../../lib/api/types';
  import AssetPreview from './AssetPreview.svelte';
  import TaskList from './TaskList.svelte';
  import { isFinished } from './factoryModel';
  import { assetsOf, fileTree, isAsset, openFile, patchToDiff, readViewed, repoGroups, shownFiles, viewedSig, writeViewed, type ShownFile, type TreeRow } from './factoryDiff';

  let { item, run = null, focus = null }: { item: FactoryItemDetail; run?: FlowRunSnapshot | null; focus?: string | null } = $props();
  const files = $derived(item.changes.files);
  /** Built, and still nothing to list: the daemon could not read the change. */
  const unread = $derived(!files.length && !!item.branch && !item.folder && item.stages.find((s) => s.stage === 'build')?.status === 'done');
  const building = $derived(!isFinished(item.state) && item.stage === 'build' && item.plan.tasks.length > 0);
  const groups = $derived(repoGroups(item.changes, isFinished(item.state)));
  const working = $derived(item.changes.working ?? []);
  const all = $derived(shownFiles(item.changes));
  const assets = $derived(assetsOf(all));
  /** Listed before "Show all". */
  const FEW = 6;
  let allAssets = $state(false);
  // The page is keyed by item id, so the ticks are read once per item.
  let viewed = $state(untrack(() => readViewed(item.id)));
  let picked = $state.raw<{ path: string; task: string | null } | null>(null);
  const open = $derived(openFile(all, picked, focus));
  const taskId = $derived(open?.task?.task_id ?? null);
  /** The person's choice for the open file; null = a picture as it looks, but
   *  the diff for a link from a review finding, which is about its code. */
  let shownAs = $state<'preview' | 'diff' | null>(null);
  const asset = $derived(!!open && isAsset(open));
  const preview = $derived(asset && (shownAs ?? (!picked && open?.change.path === focus ? 'diff' : 'preview')) === 'preview');
  let pane = $state<HTMLElement | null>(null);
  function pick(path: string, task: string | null): void {
    picked = { path, task };
    shownAs = null;
  }
  /** From the list on top: in a narrow column the pane is below the files. */
  function look(f: ShownFile): void {
    pick(f.change.path, f.task?.task_id ?? null);
    void tick().then(() => pane?.scrollIntoView({ block: 'nearest', behavior: scrollBehavior() }));
  }

  let diff = $state.raw<DiffResp | null>(null);
  let error = $state<string | null>(null);
  let loading = $state(false);
  const seq = latestOnly();
  async function load(c: FactoryFileChange, task: string | null): Promise<void> {
    const t = seq.begin();
    loading = true;
    error = null;
    try {
      const r = await factoryApi.getFactoryDiff(item.id, c.path, t.signal, task);
      if (!t.current) return;
      diff = patchToDiff(r.patch ?? '', c);
    } catch (e) {
      if (t.current) error = loadErrorText(e);
    } finally {
      if (t.current) loading = false;
    }
  }
  // Reload when the open file or its counts change (a new edit to it).
  const loadKey = $derived(open ? `${taskId ?? ''}:${viewedSig(open.change)}` : null);
  $effect(() => {
    void loadKey;
    const f = open;
    if (f && !preview) {
      void load(f.change, f.task?.task_id ?? null);
    } else {
      seq.cancel();
      diff = null;
      loading = false;
    }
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

{#snippet branchFiles(rows: TreeRow[])}
  <ul>
    {#each rows as r (r.kind + r.path)}
      {#if r.kind === 'dir'}
        {@render dir(r)}
      {:else if r.change}
        {@const f = r.change}
        {@const seen = viewed.has(viewedSig(f))}
        {@const here = open?.change === f}
        <li class="file" class:open={here} style:padding-inline-start="{r.depth * 12 + 4}px">
          <button type="button" class="tick" aria-pressed={seen} aria-label="{seen ? 'Viewed' : 'Mark as viewed'}: {f.path}" title={seen ? 'Viewed' : 'Mark as viewed'} onclick={() => toggleViewed(f)}>
            {#if seen}<Icon name="check" size={12} />{/if}
          </button>
          {@render fname(r.name, f, here, null)}
        </li>
      {/if}
    {/each}
  </ul>
{/snippet}
{#snippet dir(r: TreeRow)}
  <li class="dir" style:padding-inline-start="{r.depth * 12 + 4}px"><Icon name="folder" size={12} /><span class="ellipsis" dir="ltr">{r.name}</span></li>
{/snippet}
{#snippet fname(name: string, f: FactoryFileChange, here: boolean, task: string | null)}
  <button type="button" class="fname" aria-current={here ? 'true' : undefined} data-testid={task ? 'working-file' : 'tree-file'} title={f.path} onclick={() => pick(f.path, task)}>
    <span class="ellipsis" dir="ltr">{name}</span>
    <span class="add">+{f.additions}</span><span class="del">−{f.deletions}</span>
  </button>
{/snippet}
{#snippet choice()}
  <span class="segmented" role="group" aria-label="Show this file as">
    <button type="button" aria-pressed={preview} onclick={() => (shownAs = 'preview')}>Preview</button>
    <button type="button" aria-pressed={!preview} onclick={() => (shownAs = 'diff')}>Diff</button>
  </span>
{/snippet}

<div class="build" data-testid="view-build">
  <div class="where">
    <span>
      {#if item.folder}In <code class="mono" dir="ltr">{shortenHomePath(item.folder)}</code>, changed directly (not in Git){:else if item.branch}On branch <code class="mono" dir="ltr">{item.branch}</code>{:else}In your checkout{/if}
      {#if item.changes.base}<span class="dim">{' · '}compared with <code class="mono" dir="ltr">{item.changes.base}</code></span>{/if}
    </span>
    <span class="where-actions">
      {#if item.branch && !item.folder}<button type="button" class="btn small ghost" onclick={() => item.branch && void copyWithToast(item.branch, 'Branch name')}>Copy branch name</button>{/if}
      {#if item.work_folder}{@const root = item.work_folder}<button type="button" class="btn small ghost" title={shortenHomePath(root)} onclick={() => router.go(`ide?${new URLSearchParams({ root })}`)}>Open in IDE</button>{/if}
    </span>
  </div>
  {#if assets.length}
    <section class="assets" aria-label="Mockups and assets" data-testid="build-assets">
      <div class="assets-head">Mockups and assets</div>
      <ul>
        {#each allAssets ? assets : assets.slice(0, FEW) as a (`${a.task?.task_id ?? ''}:${a.change.path}`)}
          <li>
            <button type="button" class="btn small ghost look" aria-current={open?.change === a.change ? 'true' : undefined} title="Preview {a.change.path}" onclick={() => look(a)}>
              <Icon name="eye" size={14} /><span class="ellipsis" dir="ltr">{a.change.path}</span>
            </button>
            {#if a.task}<span class="dim">In progress</span>{/if}
          </li>
        {/each}
      </ul>
      {#if assets.length > FEW}<button type="button" class="btn small ghost" aria-expanded={allAssets} onclick={() => (allAssets = !allAssets)}>{allAssets ? 'Show fewer' : `Show all ${assets.length}`}</button>{/if}
    </section>
  {/if}
  {#if building}<TaskList {item} {run} brief />{/if}
  {#if !files.length && (item.changes.missing || unread || (!groups.length && !working.length))}
    <p class="dim" data-testid="build-empty">{#if item.changes.missing}Otto can’t list the changed files of this run. {item.changes.missing}.{:else if unread}Otto can’t list the changed files of this run. Its work is on branch <code class="mono" dir="ltr">{item.branch}</code>.{:else}No files changed yet.{/if}</p>
  {/if}
  {#if files.length || groups.length || working.length}
    <div class="split" class:alone={!open}>
      <nav class="tree" aria-label="Changed files">
        {#if files.length}
          <div class="tree-head">{viewedCount} of {files.length} viewed · <span class="add">+{item.changes.additions}</span> <span class="del">−{item.changes.deletions}</span></div>
        {:else if !groups.length && !item.changes.missing}
          <div class="tree-head">No finished changes yet</div>
        {/if}
        {#each groups as g (g.repo)}
          <section class="group" aria-label={g.name} data-testid="build-repo">
            <div class="group-head"><span class="group-name ellipsis" dir="ltr" title={g.name}>{g.name}</span><span class="dim">{g.state}</span></div>
            {#if g.rows.length}{@render branchFiles(g.rows)}{/if}
          </section>
        {:else}
          {#if files.length}{@render branchFiles(fileTree(files))}{/if}
        {/each}
        {#each working as w (w.task_id)}
          <section class="group" aria-label="In progress: {w.title}" data-testid="build-working">
            <div class="group-head"><span class="group-name" dir="auto">{w.title}</span><span class="dim">In progress, not on the branch yet</span></div>
            {#if w.files.length}
              <ul>
                {#each fileTree(w.files) as r (r.kind + r.path)}
                  {#if r.kind === 'dir'}
                    {@render dir(r)}
                  {:else if r.change}
                    {@const here = open?.change === r.change}
                    <li class="file" class:open={here} style:padding-inline-start="{r.depth * 12 + 4}px">{@render fname(r.name, r.change, here, w.task_id)}</li>
                  {/if}
                {/each}
              </ul>
              {#if w.more}<div class="tree-note">and {plural(w.more, 'more file')}</div>{/if}
            {:else}
              <div class="tree-note">No files changed yet</div>
            {/if}
          </section>
        {/each}
      </nav>
      {#if open}
        <div class="patch" data-testid="build-patch" bind:this={pane}>
          {#if open.task}<p class="patch-note" data-testid="build-unfinished">Still being written in “{open.task.title}”. It is not part of the branch yet.</p>{/if}
          {#if preview}
            <AssetPreview itemId={item.id} file={open} files={all} revision={item.rev} lead={choice} onopen={(f) => pick(f.change.path, f.task?.task_id ?? null)} />
          {:else}
            {#if asset}<div class="patch-head">{@render choice()}</div>{/if}
            <LoadState what="this file’s change" {loading} {error} empty={!diff} onretry={() => open && void load(open.change, taskId)}>
              {#if diff}<DiffViewer {diff} stateKey="factory:{item.id}:{taskId ? `${taskId}:` : ''}{open.change.path}" />{/if}
            </LoadState>
          {/if}
        </div>
      {/if}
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
  .patch-head { margin-block-end: var(--sp-3); }
  .patch-note { margin: 0 0 var(--sp-4); font-size: var(--fs-s); color: var(--text-dim); }
  .split.alone { grid-template-columns: minmax(0, 1fr); }
  .group + .group, .tree ul + .group { margin-block-start: var(--sp-4); padding-block-start: var(--sp-4); border-block-start: 1px solid var(--border); }
  .group-head { display: flex; flex-direction: column; gap: var(--sp-1); padding: 0 var(--sp-4) var(--sp-2); font-size: var(--fs-s); min-inline-size: 0; }
  .group-name { font-weight: 500; overflow-wrap: anywhere; }
  .tree-note { font-size: var(--fs-s); color: var(--text-dim); padding: var(--sp-1) var(--sp-4); }
  .assets { display: flex; flex-direction: column; align-items: flex-start; gap: var(--sp-2); font-size: var(--fs-s); min-inline-size: 0; }
  .assets-head { color: var(--text-dim); }
  .assets ul { list-style: none; margin: 0; padding: 0; display: flex; flex-wrap: wrap; gap: var(--sp-2) var(--sp-4); max-inline-size: 100%; }
  .assets li { display: flex; align-items: center; gap: var(--sp-2); min-inline-size: 0; }
  .look { min-inline-size: 0; }
  .look[aria-current] { background: var(--accent-soft); }
  @container build (max-width: 860px) {
    .split { grid-template-columns: minmax(0, 1fr); }
  }
</style>
