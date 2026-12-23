<script lang="ts">
  import { projectSecurity } from './security/projectSecurity.svelte';
  import { openExternal } from '../../lib/external';
  // Workspace & current-file Diagnostics panel: one line per problem (or grouped by file),
  // filterable by Error / Warning / Info and search text, click-to-jump to line:col, and
  // Quick Fix… (⌥⏎) anchored menu powered by LSP / code-actions. On the workbench the dock's
  // title row holds the filter button and a ⋯ with the rest; the filter row opens on demand.
  // Stacked, the filter row with every control stays.
  import { tick } from 'svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { scrollBehavior } from '../../lib/motion';
  import { lsGet, lsSet } from '../../lib/storage';
  import { toasts } from '../../lib/toast.svelte';
  import {
    ide,
    ideBasename,
    type IdeCodeAction,
    type IdeDiagnostic,
    type IdeQuickFix,
  } from './ideStore.svelte';
  import { quickFixActionsOnly } from './store/ideTypes';
  import { ideAgent } from './store/ideAgentController.svelte';
  import { groupProblems } from './ideProblemGroups';
  import { ideDockModel } from './ideDockModel.svelte';
  import { ideLayout } from './shell/ideLayout.svelte';
  import { pushIdeNavLocation } from './editor/ideEditorStoreBridge.svelte';

  const allProblems = $derived(
    projectSecurity.problems.length === 0
      ? ide.problems
      : ide.problems.length === 0
        ? projectSecurity.problems
        : [...ide.problems, ...projectSecurity.problems],
  );
  const GROUP_ITEM_CAP = 100;
  type SeverityFilter = 'all' | 'error' | 'warning' | 'info';

  let severityFilter = $state<SeverityFilter>('all');
  let currentFileOnly = $state(false);
  let query = $state('');
  let debouncedQuery = $state('');
  let collapsedFiles = $state<Record<string, boolean>>({});
  let showAllGroups = $state<Record<string, boolean>>({});
  let fixingKey = $state<string | null>(null);
  let navProblemIdx = $state(-1);
  let bodyEl = $state<HTMLDivElement | null>(null);

  const GROUPED_KEY = 'otto.ide.problemsGrouped';
  let grouped = $state(lsGet(GROUPED_KEY) === '1');
  let filterOpen = $state(false);
  const filtering = $derived(severityFilter !== 'all' || currentFileOnly || query !== '');
  const barShown = $derived(ideLayout.stack || filterOpen || filtering);

  function toggleFilterRow(): void {
    if (barShown) { resetFilters(); filterOpen = false; }
    else filterOpen = true;
  }
  function toggleGrouped(): void {
    grouped = !grouped;
    lsSet(GROUPED_KEY, grouped ? '1' : '0');
  }
  function openPanelMenu(e: MouseEvent): void {
    const none = flatOrderedProblems.length === 0;
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      { label: 'Next problem', icon: 'arrowDown', hint: '⌥F8', disabled: none, action: () => void stepProblem(1) },
      { label: 'Previous problem', icon: 'arrowUp', hint: '⌥⇧F8', disabled: none, action: () => void stepProblem(-1) },
      { separator: true },
      { label: 'Group by file', checked: grouped, action: toggleGrouped },
      ...(grouped ? [{ label: allCollapsed ? 'Expand all file groups' : 'Collapse all file groups', icon: allCollapsed ? 'unfold' as const : 'fold' as const, disabled: none, action: toggleCollapseAll }] : []),
      { separator: true },
      { label: 'Clear diagnostics', icon: 'trash', disabled: !hasClearableDiagnostics(), action: () => ide.clearProblems() },
    ], { align: 'end' });
  }

  $effect(() => {
    if (ideLayout.stack) return;
    ideDockModel.titleTools = titleTools;
    return () => { if (ideDockModel.titleTools === titleTools) ideDockModel.titleTools = null; };
  });

  $effect(() => {
    const raw = query.trim().toLowerCase();
    if (!raw) {
      debouncedQuery = '';
      return;
    }
    const t = setTimeout(() => { debouncedQuery = raw; }, 80);
    return () => clearTimeout(t);
  });

  $effect(() => {
    void [severityFilter, currentFileOnly, debouncedQuery];
    navProblemIdx = -1;
  });

  $effect(() => {
    const onStep = (e: Event): void => {
      const delta = (e as CustomEvent<{ delta?: -1 | 1 }>).detail?.delta ?? 1;
      stepProblem(delta);
    };
    window.addEventListener('otto:ide-step-problem', onStep);
    return () => window.removeEventListener('otto:ide-step-problem', onStep);
  });

  const scopedProblems = $derived(
    currentFileOnly && ide.activePath
      ? allProblems.filter((d) => d.path === ide.activePath)
      : allProblems,
  );

  const severityCounts = $derived.by(() => {
    let errors = 0;
    let warnings = 0;
    let infos = 0;
    for (let i = 0; i < scopedProblems.length; i++) {
      const sev = scopedProblems[i].severity;
      if (sev === 'error') errors++;
      else if (sev === 'warning') warnings++;
      else if (sev === 'info' || sev === 'hint') infos++;
    }
    return { errors, warnings, infos };
  });
  const errorCount = $derived(severityCounts.errors);
  const warnCount = $derived(severityCounts.warnings);
  const infoCount = $derived(severityCounts.infos);

  const indexedProblems = $derived.by(() => {
    const pathLcByPath = new Map<string, string>();
    return scopedProblems.map((d) => {
      let pathLc = pathLcByPath.get(d.path);
      if (pathLc === undefined) {
        pathLc = d.path.toLowerCase();
        pathLcByPath.set(d.path, pathLc);
      }
      return {
        diag: d,
        pathLc,
        msgLc: d.message.toLowerCase(),
        srcLc: (d.source ?? '').toLowerCase(),
        codeLc: (d.code ?? '').toLowerCase(),
      };
    });
  });

  const filteredProblems = $derived.by((): IdeDiagnostic[] => {
    const q = debouncedQuery;
    const out: IdeDiagnostic[] = [];
    for (let i = 0; i < indexedProblems.length; i++) {
      const entry = indexedProblems[i];
      const d = entry.diag;
      if (severityFilter === 'error' && d.severity !== 'error') continue;
      if (severityFilter === 'warning' && d.severity !== 'warning') continue;
      if (severityFilter === 'info' && d.severity !== 'info' && d.severity !== 'hint') continue;
      if (
        q &&
        !entry.msgLc.includes(q) &&
        !entry.pathLc.includes(q) &&
        !entry.srcLc.includes(q) &&
        !entry.codeLc.includes(q)
      ) {
        continue;
      }
      out.push(d);
    }
    return out;
  });

  const fileGroups = $derived(groupProblems(filteredProblems, (path) => ide.relativePath(path) || ideBasename(path)));

  const flatOrderedProblems = $derived.by(() => {
    const out: IdeDiagnostic[] = [];
    for (const g of fileGroups) {
      for (const entry of g.items) out.push(entry.diag);
    }
    return out;
  });

  const allCollapsed = $derived(fileGroups.length > 0 && fileGroups.every((g) => Boolean(collapsedFiles[g.path])));

  function toggleCollapseAll(): void {
    if (allCollapsed) {
      collapsedFiles = {};
    } else {
      const next: Record<string, boolean> = {};
      for (const g of fileGroups) next[g.path] = true;
      collapsedFiles = next;
    }
  }

  function diagKey(d: IdeDiagnostic, idx: number): string {
    return `${d.path}:${d.line}:${d.column ?? 1}:${d.severity}:${idx}`;
  }

  function toggleFile(path: string): void {
    collapsedFiles = { ...collapsedFiles, [path]: !collapsedFiles[path] };
  }

  function jumpToProblem(d: IdeDiagnostic, flatIdx?: number): void {
    if (flatIdx !== undefined) navProblemIdx = flatIdx;
    if (ide.activePath) pushIdeNavLocation(ide.activePath, ide.cursorInfo.line, ide.cursorInfo.col);
    void ide.openFile(d.path, { line: d.line, col: d.column ?? 1, preview: false });
  }

  async function stepProblem(delta: -1 | 1): Promise<void> {
    const total = flatOrderedProblems.length;
    if (total === 0) return;
    navProblemIdx = navProblemIdx < 0
      ? (delta > 0 ? 0 : total - 1)
      : (navProblemIdx + delta + total) % total;
    const target = flatOrderedProblems[navProblemIdx];
    if (!target) return;
    if (collapsedFiles[target.path]) {
      const next = { ...collapsedFiles };
      delete next[target.path];
      collapsedFiles = next;
    }
    const grp = fileGroups.find((g) => g.path === target.path);
    const posInGroup = grp ? grp.items.findIndex((it) => it.flatIdx === navProblemIdx) : -1;
    if (posInGroup >= GROUP_ITEM_CAP && !showAllGroups[target.path]) {
      showAllGroups = { ...showAllGroups, [target.path]: true };
    }
    jumpToProblem(target, navProblemIdx);
    await tick();
    bodyEl?.querySelector<HTMLElement>(`[data-prob-idx="${navProblemIdx}"]`)?.scrollIntoView({
      block: 'nearest',
      behavior: scrollBehavior(),
    });
  }

  function resetFilters(): void {
    severityFilter = 'all';
    currentFileOnly = false;
    query = '';
    debouncedQuery = '';
    navProblemIdx = -1;
  }

  function hasConcreteEdit(act: IdeCodeAction | IdeQuickFix): boolean {
    return Boolean(
      (act.edits && act.edits.length > 0) ||
        ('replacement_content' in act && typeof act.replacement_content === 'string') ||
        ('replacement' in act && (typeof act.replacement === 'string' || act.delete_line)),
    );
  }

  async function applyPreferredQuickFix(anchor: HTMLElement | null, d: IdeDiagnostic, key: string): Promise<void> {
    if (d.quick_fixes && d.quick_fixes.length > 0 && hasConcreteEdit(d.quick_fixes[0])) {
      await ide.applyCodeAction(d.path, d.quick_fixes[0]);
      return;
    }
    fixingKey = key;
    try {
      const actions = await ide.fetchCodeActions(d.path, d.line, d.column ?? 1);
      const concrete = actions.filter(hasConcreteEdit);
      if (concrete.length === 1 || concrete.some((a) => a.is_preferred)) {
        const chosen = concrete.find((a) => a.is_preferred) ?? concrete[0];
        await ide.applyCodeAction(d.path, chosen);
        return;
      }
      if (concrete.length > 1) {
        if (!anchor?.isConnected) return;
        ctxMenu.showAt(
          anchor,
          concrete.map((act) => ({
            label: act.title,
            icon: 'bulb' as const,
            hint: act.kind,
            action: () => void ide.applyCodeAction(d.path, act),
          })),
          { align: 'end' },
        );
        return;
      }
      toasts.info('No automatic quick fix available for this diagnostic');
    } finally {
      fixingKey = null;
    }
  }

  function onProblemKeydown(e: KeyboardEvent, d: IdeDiagnostic, key: string): void {
    if (e.altKey && e.key === 'Enter' && !e.metaKey && !e.ctrlKey && !e.shiftKey) {
      e.preventDefault();
      e.stopPropagation();
      if (fixingKey === key) return;
      const cur = e.currentTarget as HTMLElement | null;
      const anchor = cur?.closest('.prob-row')?.querySelector<HTMLElement>('[data-testid="ide-problem-apply-quickfix"]') ?? cur;
      void applyPreferredQuickFix(anchor, d, key);
    }
  }

  let quickFixSeq = 0;
  async function openQuickFixes(anchor: HTMLElement | null, d: IdeDiagnostic, key: string): Promise<void> {
    const seq = ++quickFixSeq;
    fixingKey = key;
    try {
      const fetched = await ide.fetchCodeActions(d.path, d.line, d.column ?? 1).catch(() => []);
      if (seq !== quickFixSeq || !anchor?.isConnected) return;
      const fixes = quickFixActionsOnly(fetched);
      const actions = fixes.length > 0 ? fixes : (d.quick_fixes ?? []);
      const items: MenuItem[] =
        actions.length > 0
          ? actions.map((act) => ({
              label: act.title,
              icon: 'bulb' as const,
              hint: ('kind' in act && act.kind) ? act.kind : '⌥⏎',
              action: () => {
                void ide.applyCodeAction(d.path, act);
              },
            }))
          : [{ label: 'No automatic quick fixes here', disabled: true }];
      items.push(
        { separator: true },
        {
          label: `Jump to ${ideBasename(d.path)}:${d.line}`,
          icon: 'file',
          action: () => jumpToProblem(d),
        },
        {
          label: 'Copy diagnostic message',
          icon: 'copy',
          action: () => void copyWithToast(d.message, 'diagnostic'),
        },
        // The rule's guide (JX001 → jenkins.io …), as the editor tooltip links it.
        ...(d.href ? [{ label: `Why ${d.code ?? 'this rule'}? Open the guide`, icon: 'external' as const, action: () => void openExternal(d.href) }] : []),
        { separator: true },
        {
          label: 'Ask Agent to fix…',
          icon: 'assistant',
          action: () => ideAgent.attachDiagnostic(d, { openPanel: true }),
        },
      );
      ctxMenu.showAt(anchor, items, { align: 'end' });
    } finally {
      if (seq === quickFixSeq) fixingKey = null;
    }
  }
  function hasClearableDiagnostics() {
    return ide.problems.length > 0;
  }
</script>

{#snippet titleTools()}
  {#if flatOrderedProblems.length > 0 && navProblemIdx >= 0}
    <span class="prob-step-counter dim">{navProblemIdx + 1} / {flatOrderedProblems.length}</span>
  {/if}
  <button type="button" class="icon-btn prob-title-btn" aria-label="Filter problems" title="Filter problems" aria-pressed={barShown} onclick={toggleFilterRow} data-testid="ide-problems-filter-btn">
    <Icon name="filter" size={12} />
  </button>
  <button type="button" class="icon-btn prob-title-btn" aria-label="Problems actions" title="Problems actions" aria-haspopup="menu" onclick={openPanelMenu} data-testid="ide-problems-more">
    <Icon name="more" size={12} />
  </button>
{/snippet}

<div class="prob-root" data-testid="ide-problems-panel">
  {#if barShown}
  <header class="prob-bar">
    <div class="segmented" role="group" aria-label="Filter diagnostics by severity">
      <button
        type="button"
        aria-pressed={severityFilter === 'all'}
        onclick={() => (severityFilter = 'all')}
      >
        All ({scopedProblems.length})
      </button>
      <button
        type="button"
        aria-pressed={severityFilter === 'error'}
        onclick={() => (severityFilter = 'error')}
      >
        Errors ({errorCount})
      </button>
      <button
        type="button"
        aria-pressed={severityFilter === 'warning'}
        onclick={() => (severityFilter = 'warning')}
      >
        Warnings ({warnCount})
      </button>
      <button
        type="button"
        aria-pressed={severityFilter === 'info'}
        onclick={() => (severityFilter = 'info')}
      >
        Info ({infoCount})
      </button>
    </div>

    {#if ide.activePath}
      <button
        type="button"
        class="chip"
        aria-pressed={currentFileOnly}
        onclick={() => (currentFileOnly = !currentFileOnly)}
      >
        Current file
      </button>
    {/if}

    <span class="grow"></span>

    <div class="input-group prob-search">
      <Icon name="search" size={12} />
      <input
        type="search"
        dir="ltr"
        aria-label="Filter problems"
        placeholder="Filter problems…"
        bind:value={query}
        onkeydown={(e) => { if (e.key === 'Escape' && query) { e.preventDefault(); query = ''; debouncedQuery = ''; } }}
      />
    </div>

    {#if ideLayout.stack}
    {#if flatOrderedProblems.length > 0 && navProblemIdx >= 0}
      <span class="prob-step-counter mono dim">{navProblemIdx + 1} / {flatOrderedProblems.length}</span>
    {/if}
    <button
      type="button"
      class="icon-btn"
      aria-label="Previous problem"
      title="Previous problem (⌥⇧F8)"
      disabled={flatOrderedProblems.length === 0}
      onclick={() => void stepProblem(-1)}
    >
      <Icon name="arrowUp" size={13} />
    </button>
    <button
      type="button"
      class="icon-btn"
      aria-label="Next problem"
      title="Next problem (⌥F8)"
      disabled={flatOrderedProblems.length === 0}
      onclick={() => void stepProblem(1)}
    >
      <Icon name="arrowDown" size={13} />
    </button>
    <button
      type="button"
      class="icon-btn"
      aria-label={allCollapsed ? 'Expand all file groups' : 'Collapse all file groups'}
      title={allCollapsed ? 'Expand all file groups' : 'Collapse all file groups'}
      disabled={fileGroups.length === 0}
      onclick={toggleCollapseAll}
    >
      <Icon name={allCollapsed ? 'unfold' : 'fold'} size={13} />
    </button>
    <button
      type="button"
      class="icon-btn"
      aria-label="Clear diagnostics"
      title="Clear diagnostics"
      disabled={!hasClearableDiagnostics()}
      onclick={() => ide.clearProblems()}
    >
      <Icon name="trash" size={13} />
    </button>
    {/if}
  </header>
  {/if}

  <div class="prob-body" bind:this={bodyEl}>
    {#if allProblems.length === 0}
      <EmptyState
        icon="check"
        title="No reported problems"
        body="Compiler, linter, and language-server diagnostics for your workspace appear here."
        headingLevel={2}
      />
    {:else if fileGroups.length === 0}
      <EmptyState
        icon="filter"
        title="No matching problems"
        body="No diagnostics match the active filter."
        actionLabel="Clear filters"
        actionKind="secondary"
        onaction={resetFilters}
        headingLevel={2}
      />
    {:else}
      {#each fileGroups as group (group.path)}
        {@const collapsed = grouped && !!collapsedFiles[group.path]}
        <section class="prob-group" aria-label={`Diagnostics in ${group.relPath}`}>
          {#if grouped}
          <button
            type="button"
            class="prob-file-head"
            aria-expanded={!collapsed}
            onclick={() => toggleFile(group.path)}
          >
            <Icon name={collapsed ? 'chevronRight' : 'chevronDown'} size={12} />
            <Icon name="file" size={12} />
            <span class="prob-file-path mono ellipsis" dir="ltr" title={group.path}>
              {group.relPath}
            </span>
            <Badge
              tone={group.errors > 0 ? 'bad' : group.warnings > 0 ? 'warn' : 'info'}
              variant="outline"
              label={String(group.items.length)}
            />
          </button>
          {/if}

          {#if !collapsed}
            {@const groupItems = !showAllGroups[group.path] && group.items.length > GROUP_ITEM_CAP ? group.items.slice(0, GROUP_ITEM_CAP) : group.items}
            {#each groupItems as { diag: d, flatIdx }, idx (diagKey(d, idx))}
              {@const k = diagKey(d, idx)}
              <div class="prob-row reveal-host" class:is-active={flatIdx === navProblemIdx} data-prob-idx={flatIdx}>
                <button type="button" class="prob-jump" onclick={() => jumpToProblem(d, flatIdx)} onkeydown={(e) => onProblemKeydown(e, d, k)}>
                  {#if d.severity === 'error'}
                    <span class="prob-sev is-err" aria-hidden="true"><Icon name="x" size={12} /></span>
                    <span class="sr-only">Error:</span>
                  {:else if d.severity === 'warning'}
                    <span class="prob-sev is-warn" aria-hidden="true"><Icon name="warning" size={12} /></span>
                    <span class="sr-only">Warning:</span>
                  {:else}
                    <span class="prob-sev is-info" aria-hidden="true"><Icon name="info" size={12} /></span>
                    <span class="sr-only">Info:</span>
                  {/if}
                  <span class="prob-msg" dir="auto">{d.message}</span>
                  <span class="prob-loc dim" dir="ltr" title={grouped ? undefined : group.relPath}>{grouped ? '' : ideBasename(d.path)}:{d.line}{grouped ? `:${d.column ?? 1}` : ''}</span>
                  {#if d.source || d.code}
                    <span class="prob-meta dim" dir="ltr">{d.source && d.code ? `${d.source} · ${d.code}` : (d.source || d.code)}</span>
                  {/if}
                </button>

                <div class="prob-acts reveal-on-hover">
                <button
                  type="button"
                  class="icon-btn"
                  aria-label="Copy diagnostic message"
                  title="Copy diagnostic message"
                  onclick={() => void copyWithToast(d.message, 'diagnostic')}
                >
                  <Icon name="copy" size={12} />
                </button>
                <button
                  type="button"
                  class="btn small prob-fix"
                  aria-keyshortcuts="Alt+Enter"
                  disabled={fixingKey === k}
                  title={d.quick_fixes?.[0]?.title ? `Apply Quick Fix: ${d.quick_fixes[0].title} (⌥⏎)` : 'Apply automatic Quick Fix (⌥⏎)'}
                  onclick={(e) => void applyPreferredQuickFix(e.currentTarget as HTMLElement | null, d, k)}
                  onkeydown={(e) => onProblemKeydown(e, d, k)}
                  data-testid="ide-problem-apply-quickfix"
                >
                  <Icon name="bulb" size={12} />
                  <span>{fixingKey === k ? 'Applying…' : (d.quick_fixes?.[0]?.title || 'Apply Quick Fix')}</span>
                </button>
                <button
                  type="button"
                  class="icon-btn"
                  aria-label="More quick fix options"
                  title="More quick fix options…"
                  disabled={fixingKey === k}
                  onclick={(e) => void openQuickFixes(e.currentTarget as HTMLElement | null, d, k)}
                >
                  <Icon name="more" size={12} />
                </button>
                <button
                  type="button"
                  class="btn small ghost prob-agent-btn"
                  aria-label="Ask Agent to fix"
                  title="Ask Agent to fix"
                  onclick={() => ideAgent.attachDiagnostic(d, { openPanel: true })}
                  data-testid="ide-problem-fix-agent"
                >
                  <Icon name="assistant" size={12} />
                  <span>Ask Agent</span>
                </button>
                </div>
              </div>
            {/each}
            {#if !showAllGroups[group.path] && group.items.length > GROUP_ITEM_CAP}
              <div class="prob-row">
                <button type="button" class="btn small ghost" onclick={() => (showAllGroups = { ...showAllGroups, [group.path]: true })}>
                  Show all {group.items.length} diagnostics in {group.relPath}
                </button>
              </div>
            {/if}
          {/if}
        </section>
      {/each}
    {/if}
  </div>
</div>

<style>
  .prob-root {
    display: flex;
    flex-direction: column;
    block-size: 100%;
    min-block-size: 0;
    min-inline-size: 0;
    background: var(--surface);
    container-type: inline-size;
  }
  .prob-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding-block: 4px;
    padding-inline: 10px;
    border-block-end: 1px solid var(--border);
    background: var(--surface);
    flex-shrink: 0;
  }
  .prob-search {
    block-size: 24px;
    inline-size: 190px;
    font-size: var(--fs-xs);
  }
  .prob-body {
    flex: 1;
    min-block-size: 0;
    padding-block-start: var(--sp-1); /* the first row's focus ring */
    overflow-y: auto;
  }
  .prob-file-head {
    display: flex;
    align-items: center;
    gap: 6px;
    inline-size: 100%;
    padding-block: 6px;
    padding-inline: 10px;
    border: 0;
    background: var(--surface-2);
    color: var(--text);
    font-size: var(--fs-xs);
    font-weight: 600;
    text-align: start;
    cursor: pointer;
  }
  .prob-file-head:hover {
    background: var(--hover);
  }
  .prob-file-path {
    flex: 1;
    font-size: var(--fs-xs);
  }
  .prob-row {
    position: relative;
    display: flex;
    align-items: center;
    gap: 6px;
    padding-inline-end: 8px;
  }
  /* Over the row's end, so a hidden button takes no room from the message; a touch screen,
     where they always show, gives them a place of their own. */
  .prob-acts {
    position: absolute;
    inset-block: 0;
    inset-inline-end: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    padding-inline: 8px;
    background: var(--surface-2);
  }
  .prob-title-btn {
    block-size: 22px;
    inline-size: 22px;
  }
  @media (hover: none) {
    .prob-acts {
      position: static;
      padding-inline: 0;
      background: none;
    }
  }
  @media (pointer: coarse) {
    .prob-title-btn {
      block-size: var(--hit-min);
      inline-size: var(--hit-min);
    }
  }
  .prob-row:hover {
    background: var(--hover);
  }
  .prob-row.is-active {
    background: var(--sel-fill);
    box-shadow: var(--sel-edge);
  }
  .prob-step-counter {
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .prob-jump {
    flex: 1;
    min-inline-size: 0;
    display: flex;
    align-items: center;
    gap: 8px;
    padding-block: 6px;
    padding-inline: 14px 8px;
    border: 0;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
  }
  .prob-sev {
    display: inline-flex;
    align-items: center;
    flex-shrink: 0;
  }
  .prob-sev.is-err {
    color: var(--danger);
  }
  .prob-sev.is-warn {
    color: var(--warning);
  }
  .prob-sev.is-info {
    color: var(--info);
  }
  .prob-msg {
    flex: 0 1 auto;
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .prob-meta {
    flex-shrink: 0;
    font-size: var(--fs-xs);
  }
  .prob-loc {
    flex-shrink: 0;
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  .prob-fix,
  .prob-agent-btn {
    flex-shrink: 0;
  }
  .prob-agent-btn {
    color: var(--accent-text);
  }
  /* A narrow dock: the message keeps a line of its own over its source and
     place (they used to squeeze it to a few letters a line). */
  @container (max-width: 820px) {
    .prob-jump {
      flex-wrap: wrap;
      row-gap: 2px;
    }
    .prob-msg {
      flex-basis: calc(100% - 32px);
    }
    .prob-meta {
      margin-inline-start: 20px;
      flex-shrink: 1;
      min-inline-size: 0;
      overflow-wrap: anywhere;
    }
  }
  @media (max-width: 640px) {
    .prob-search {
      inline-size: 100%;
    }
    .prob-jump {
      flex-wrap: wrap;
      padding-inline-start: 12px;
    }
  }
</style>
