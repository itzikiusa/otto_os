<script lang="ts" module>
  import { getNumberFormat } from '../../../lib/intlCache';
  const GOOPT_US_INT_FMT = getNumberFormat('en-US');
</script>

<script lang="ts">
  // Go Optimization tool window (GoLand's "Go Optimization"): escape analysis, struct
  // field order and pprof profiles for the open Go project. Runs only on a click; the
  // tool, scope, results, selection and scroll are kept per project (ideGoOptModel.ts).
  import { tick, untrack } from 'svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import Tabs, { type TabItem } from '../../../lib/components/Tabs.svelte';
  import VirtualList from '../../../lib/components/VirtualList.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { git } from '../../../lib/stores/git.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import type { GoEscapeKind } from '../../../lib/api/types';
  import { ideGit } from '../git/ideGitController.svelte';
  import { ide, ideBasename } from '../ideStore.svelte';
  import IdeGoProfileView from './IdeGoProfileView.svelte';
  import IdeGoStructsView from './IdeGoStructsView.svelte';
  import { escapeKey, escapeRows, scopePaths, uncommittedGoFiles, type EscapeRow, type GoOptScope, type GoOptTool } from './ideGoOptModel';
  import { ideGoOpt } from './ideGoOptState.svelte';

  $effect(() => {
    const root = ide.target.root;
    untrack(() => ideGoOpt.useProject(root));
  });

  const v = $derived(ideGoOpt.view);
  const local = $derived(ide.target.kind === 'local');

  const TOOLS: readonly TabItem<GoOptTool>[] = [
    { id: 'escape', label: 'Escape analysis', icon: 'zap', testid: 'ide-goopt-tab-escape' },
    { id: 'structs', label: 'Struct layout', icon: 'layers', testid: 'ide-goopt-tab-structs' },
    { id: 'profile', label: 'Profiles', icon: 'chart', testid: 'ide-goopt-tab-profile' },
  ];
  const SCOPES: { id: GoOptScope; label: string }[] = [
    { id: 'project', label: 'Whole project' },
    { id: 'changes', label: 'Uncommitted files' },
    { id: 'file', label: 'Current file' },
    { id: 'custom', label: 'Custom path' },
  ];
  const KINDS: { id: GoEscapeKind; label: string }[] = [
    { id: 'escape', label: 'Escapes to heap' },
    { id: 'moved', label: 'Moved to heap' },
    { id: 'leak', label: 'Leaking params' },
    { id: 'stack', label: 'Stays on stack' },
    { id: 'inline', label: 'Inlining' },
    { id: 'other', label: 'Other' },
  ];

  const changed = $derived(uncommittedGoFiles(ideGit.repos, git.statusById));
  const paths = $derived(scopePaths(v.scope, { activePath: ide.activePath, customPath: v.customPath, changed }));
  const scopeHint = $derived(
    paths !== null ? '' : v.scope === 'file' ? 'Open a Go file first.' : v.scope === 'custom' ? 'Enter a file or folder.' : 'No uncommitted Go files.',
  );

  function run(): void {
    if (v.tool === 'profile') void ideGoOpt.capture(ide.targetPayload);
    else if (paths) void ideGoOpt.analyze(ide.targetPayload, paths);
  }

  const kindCounts = $derived.by(() => {
    const c: Partial<Record<GoEscapeKind, number>> = {};
    for (const it of v.escape?.items ?? []) c[it.kind] = (c[it.kind] ?? 0) + 1;
    return c;
  });
  const rows = $derived(v.escape ? escapeRows(v.escape.items, v.kinds, v.folded) : []);
  const rowH = $derived(viewport.isMobile ? 44 : 28);

  function toggleKind(k: GoEscapeKind): void {
    ideGoOpt.patch({ kinds: v.kinds.includes(k) ? v.kinds.filter((x) => x !== k) : [...v.kinds, k] });
  }

  function toggleFold(path: string): void {
    ideGoOpt.patch({ folded: v.folded.includes(path) ? v.folded.filter((p) => p !== path) : [...v.folded, path] });
  }

  function openMore(e: MouseEvent): void {
    ctxMenu.show(e, [
      { label: 'Mark heap escapes in the editor', checked: v.annotate, action: () => ideGoOpt.patch({ annotate: !v.annotate }) },
      { label: 'Clear results', icon: 'trash', disabled: !v.escape && !v.structs, action: () => ideGoOpt.patch({ escape: null, structs: null, escapeSel: null, structSel: null }) },
    ]);
  }

  // Scroll is kept per list: restore it when the list mounts, save it as it moves.
  let listEl: HTMLElement | undefined = $state();
  $effect(() => {
    const el = listEl;
    if (!el) return;
    const top = untrack(() => v.escapeScroll);
    void tick().then(() => {
      const vp = el.firstElementChild as HTMLElement | null;
      if (vp) vp.scrollTop = top;
    });
  });
  let scrollTimer: ReturnType<typeof setTimeout> | undefined;
  function onListScroll(e: Event): void {
    const top = (e.target as HTMLElement).scrollTop;
    clearTimeout(scrollTimer);
    scrollTimer = setTimeout(() => {
      scrollTimer = undefined;
      ideGoOpt.patch({ escapeScroll: top });
    }, 150);
  }
  $effect(() => () => {
    clearTimeout(scrollTimer);
    scrollTimer = undefined;
  });

  function openItem(row: Extract<EscapeRow, { kind: 'item' }>): void {
    ideGoOpt.patch({ escapeSel: escapeKey(row.item) });
    void ide.openFile(row.item.path, { line: row.item.line, col: row.item.col });
  }
</script>

<div class="gopt" data-testid="ide-goopt-panel">
  <div class="gopt-bar">
    <Tabs tabs={TOOLS} value={v.tool} onchange={(t) => ideGoOpt.patch({ tool: t })} label="Go optimization tools" size="s" testid="ide-goopt-tools">
      {#snippet trailing()}
        <div class="gopt-actions">
          {#if v.tool !== 'profile'}
            <select class="input gopt-scope" aria-label="Scope" title="What to analyze" value={v.scope} onchange={(e) => ideGoOpt.patch({ scope: e.currentTarget.value as GoOptScope })} data-testid="ide-goopt-scope">
              {#each SCOPES as s (s.id)}<option value={s.id}>{s.label}</option>{/each}
            </select>
            {#if v.scope === 'custom'}
              <input class="input mono gopt-path" dir="ltr" placeholder="pkg/cache or pkg/cache/lru.go" aria-label="Custom path" value={v.customPath} onchange={(e) => ideGoOpt.patch({ customPath: e.currentTarget.value })} />
            {/if}
          {/if}
          {#if ideGoOpt.running}
            <button type="button" class="btn small" onclick={() => void ideGoOpt.stop()} data-testid="ide-goopt-stop"><Icon name="stop" size={12} /> Stop</button>
          {:else}
            <button type="button" class="btn small primary" disabled={!local || (v.tool !== 'profile' && !paths)} title={scopeHint || undefined} onclick={run} data-testid="ide-goopt-run">
              <Icon name="play" size={12} /> {v.tool === 'profile' ? 'Capture' : 'Run'}
            </button>
          {/if}
          <button type="button" class="icon-btn" aria-label="More Go optimization options" title="More options" onclick={openMore}><Icon name="more" size={13} /></button>
        </div>
      {/snippet}
    </Tabs>
  </div>

  {#if !local}
    <EmptyState variant="panel" icon="server" title="Local projects only" body="Go Optimization runs the Go toolchain on this Mac. Open the project locally to use it." />
  {:else}
    {#if ideGoOpt.error && !ideGoOpt.running}
      <div class="gopt-error">
        <EmptyState variant="panel" tone="error" icon="warning" title="The run failed" actionLabel="Retry" actionKind="secondary" onaction={run}>
          <pre class="gopt-errtext">{ideGoOpt.error}</pre>
        </EmptyState>
      </div>
    {/if}
    {#if ideGoOpt.running && ideGoOpt.running !== 'profile'}
      {@const status = ideGoOpt.running === 'escape' ? 'Building with -gcflags=-m…' : 'Reading struct layouts…'}
      <div class="gopt-status" use:announceShown={status}><span class="spinner" aria-hidden="true"></span>{status}</div>
    {/if}

    {#if v.tool === 'escape'}
      {#if !v.escape}
        {#if !ideGoOpt.running && !ideGoOpt.error}
          <EmptyState variant="panel" icon="zap" title="See what escapes to the heap" body="Builds the scope with go build -gcflags=-m and lists each value the compiler moves to the heap, grouped by file." />
        {/if}
      {:else}
        <div class="gopt-kinds" role="group" aria-label="Show">
          {#each KINDS as k (k.id)}
            <button type="button" class="gopt-chip" class:on={v.kinds.includes(k.id)} aria-pressed={v.kinds.includes(k.id)} onclick={() => toggleKind(k.id)}>
              {k.label} <span class="gopt-count">{kindCounts[k.id] ?? 0}</span>
            </button>
          {/each}
          {#if v.escape.truncated}<span class="gopt-note">Showing the first {GOOPT_US_INT_FMT.format(v.escape.items.length)} — narrow the scope for the rest.</span>{/if}
        </div>
        {#if v.escape.error}<p class="gopt-note warn">Part of the scope didn’t build: {v.escape.error.split('\n')[0]}</p>{/if}
        {#if rows.length === 0}
          <EmptyState variant="panel" icon="check" title="Nothing to show" body={v.escape.items.length ? 'No diagnostics of the kinds selected above.' : 'The compiler reported nothing for this scope.'} />
        {:else}
          <div class="gopt-list" bind:this={listEl} onscrollcapture={onListScroll}>
            <VirtualList items={rows} estimateHeight={rowH} class="gopt-vlist" key={(r) => (r.kind === 'file' ? `f:${r.path}` : `i:${escapeKey(r.item)}`)}>
              {#snippet row(r)}
                {#if r.kind === 'file'}
                  <button type="button" class="gopt-file" style:block-size="{rowH}px" aria-expanded={!r.folded} onclick={() => toggleFold(r.path)} title={r.path}>
                    <Icon name={r.folded ? 'chevronRight' : 'chevronDown'} size={12} />
                    <span class="gopt-fname">{ideBasename(r.path)}</span>
                    <span class="gopt-dir">{ide.relativePath(r.path)}</span>
                    <span class="gopt-count">{r.count}</span>
                  </button>
                {:else}
                  <button type="button" class="gopt-item" style:block-size="{rowH}px" class:sel={v.escapeSel === escapeKey(r.item)} onclick={() => openItem(r)} title={r.item.message}>
                    <span class="gopt-kind k-{r.item.kind}">{r.item.kind === 'moved' ? 'moved' : r.item.kind === 'escape' ? 'heap' : r.item.kind}</span>
                    <span class="gopt-loc">{r.item.line}:{r.item.col}</span>
                    <span class="gopt-msg">{r.item.message}</span>
                  </button>
                {/if}
              {/snippet}
            </VirtualList>
          </div>
        {/if}
      {/if}
    {:else if v.tool === 'structs'}
      <IdeGoStructsView />
    {:else}
      <IdeGoProfileView />
    {/if}
  {/if}
</div>

<style>
  .gopt { display: flex; flex-direction: column; block-size: 100%; min-block-size: 0; min-inline-size: 0; background: var(--surface); container-type: inline-size; }
  .gopt-bar { flex-shrink: 0; border-block-end: 1px solid var(--border); padding-inline-end: 6px; }
  .gopt-actions { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; padding-block: 4px; }
  .gopt-scope { inline-size: auto; min-inline-size: 0; font-size: var(--fs-xs); }
  .gopt-path { inline-size: 220px; max-inline-size: 40cqi; font-size: var(--fs-xs); }
  .gopt-error { flex-shrink: 0; max-block-size: 60%; overflow-y: auto; }
  .gopt-errtext { margin: 0; max-inline-size: 100%; text-align: start; white-space: pre-wrap; overflow-wrap: anywhere; max-block-size: 9em; overflow-y: auto; font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text); }
  .gopt-status { display: flex; align-items: center; gap: 8px; padding: 6px 10px; font-size: var(--fs-xs); color: var(--text-dim); }
  .gopt-kinds { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; padding: 6px 10px; flex-shrink: 0; }
  .gopt-chip { display: inline-flex; align-items: center; gap: 6px; min-block-size: 24px; padding-inline: 8px; border: 1px solid var(--border); border-radius: 999px; background: transparent; color: var(--text-dim); font-size: var(--fs-xs); cursor: pointer; }
  .gopt-chip.on { border-color: var(--accent-solid); background: var(--accent-soft); color: var(--accent-text); }
  .gopt-count { font-variant-numeric: tabular-nums; color: var(--text-dim); font-size: var(--fs-xs); }
  .gopt-note { margin: 0; padding-inline: 10px; font-size: var(--fs-xs); color: var(--text-dim); }
  .gopt-note.warn { color: var(--warning); padding-block-end: 4px; }
  .gopt-list { flex: 1; min-block-size: 0; display: flex; flex-direction: column; }
  .gopt-list :global(.gopt-vlist) { flex: 1; min-block-size: 0; }
  .gopt-file, .gopt-item { display: flex; align-items: center; gap: 8px; inline-size: 100%; padding-inline: 10px; border: 0; background: transparent; color: var(--text); font-size: var(--fs-xs); text-align: start; cursor: pointer; }
  .gopt-file { background: var(--surface-2); font-weight: 600; }
  .gopt-item { padding-inline-start: 24px; }
  .gopt-file:hover, .gopt-item:hover { background: var(--hover); }
  .gopt-item.sel { background: var(--sel-fill); box-shadow: var(--sel-edge); }
  .gopt-fname { flex-shrink: 0; }
  .gopt-dir { flex: 1; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 400; color: var(--text-dim); }
  .gopt-kind { flex-shrink: 0; min-inline-size: 52px; padding-inline: 6px; border-radius: var(--radius-s); font-size: var(--fs-xs); text-align: center; background: var(--surface-2); color: var(--text-dim); }
  .gopt-kind.k-escape, .gopt-kind.k-moved { background: var(--warning-soft); color: var(--warning); }
  .gopt-kind.k-leak { background: var(--info-soft); color: var(--info); }
  .gopt-kind.k-stack { background: var(--success-soft); color: var(--success); }
  .gopt-loc { flex-shrink: 0; min-inline-size: 48px; font-variant-numeric: tabular-nums; color: var(--text-dim); }
  .gopt-msg { flex: 1; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--font-mono); }
  @media (pointer: coarse) {
    .gopt-chip { min-block-size: var(--hit-min); }
    .gopt-actions :global(.btn), .gopt-actions :global(.icon-btn), .gopt-scope { min-block-size: var(--hit-min); }
  }
</style>
