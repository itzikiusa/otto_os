<script lang="ts">
  // GitKraken-style top-level repo tab strip for the Git page. Each tab is one
  // OPEN repo (name + a status dot + a close ✕, and its current branch when
  // the strip has room — see `fitBranches`; the branch is always in the
  // tab's tooltip and accessible name). Click to
  // activate, middle-click to close, drag to reorder (mirrors shell/TabBar).
  // The tabs that do not fit the header go under a "+N" menu at the strip's
  // end (the active one is always a tab). The
  // trailing + button opens a picker of repos not already open. Styled like
  // ApiPage's `.req-tabs`. Workspace-independent — driven entirely by the git
  // store's open-tabs state, which persists across restarts.
  import { flushSync, tick, untrack } from 'svelte';
  import type { Repo } from '../../lib/api/types';
  import { git } from '../../lib/stores/git.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { onTabKey } from '../../lib/tabKeys';
  import { branchMode, repoTabLabel } from './repoTabFit';

  interface Props {
    /** Open a repo as a tab (parent loads/wires the active RepoView). */
    onopen: (repoId: string) => void;
    /** Open the "Add repository" flow in a given mode (parent owns the modal). */
    onadd: (mode: 'register' | 'clone' | 'browse') => void;
    /** Rendered inside the PageHeader bar (pill tabs, no own border row). */
    embedded?: boolean;
    /** The page-level Focus view is showing: its entry is pressed and no
     *  repo tab reads as selected. */
    focus?: boolean;
    /** Toggle Focus. Without it the Focus entry isn't rendered. */
    ontogglefocus?: () => void;
  }
  let { onopen, onadd, embedded = false, focus = false, ontogglefocus }: Props = $props();
  /** Open repos whose tabs don't fit the header: listed under the "+N" menu. */
  let hiddenIds = $state<string[]>([]);
  /** So tight that even the active tab needs Focus's word: Focus is its icon. */
  let focusIcon = $state(false);
  let focusLabelW = 0;
  let stripEl = $state<HTMLDivElement | null>(null);

  const selectedId = $derived(focus ? null : git.activeRepoId);

  const byId = $derived(new Map(git.allRepos.map((r) => [r.id, r])));
  const openRepos = $derived(
    git.openRepoIds.map((id) => byId.get(id)).filter((r): r is Repo => r != null),
  );
  const closedRepos = $derived(git.allRepos.filter((r) => !git.openRepoIds.includes(r.id)));
  const hiddenRepos = $derived(openRepos.filter((r) => hiddenIds.includes(r.id)));

  // ── Per-repo status (branch + dirty dot) ─────────────────────────────────
  // Status is owned by the git store (shared with RepoView + the auto-fetch
  // loop). Lazily load it once per open repo so the strip shows the live branch
  // + a clean/dirty indicator; the auto-fetch loop keeps it fresh thereafter.
  // `untrack` the loads so this effect re-runs only when the OPEN set changes,
  // not on every status write the loop makes.
  $effect(() => {
    const ids = git.openRepoIds;
    untrack(() => {
      for (const id of ids) git.ensureStatus(id);
    });
  });

  function branchOf(id: string): string | null {
    return git.statusById[id]?.branch ?? null;
  }
  function isDirty(id: string): boolean {
    return (git.statusById[id]?.changes.length ?? 0) > 0;
  }

  function openPicker(e: MouseEvent): void {
    // ALWAYS offer ways to add a new repo (clone or local) — even when every
    // registered repo is already open — then list any not-yet-open repos to
    // open. Picking one that's already open just activates it (openRepoTab is
    // idempotent), so there's no duplicate-tab risk.
    // The repo list is data-driven and can be long — searchable, and capped at
    // a dozen visible rows (the search narrows into the rest). The three add
    // actions stay pinned above the list.
    ctxMenu.show(
      e,
      [
        { label: 'Clone a repository…', icon: 'download', pinned: true, action: () => onadd('clone') },
        { label: 'Browse remote to clone…', icon: 'globe', pinned: true, action: () => onadd('browse') },
        { label: 'Add a local repository…', icon: 'folder', pinned: true, action: () => onadd('register') },
        ...(closedRepos.length > 0 ? [{ separator: true }] : []),
        ...closedRepos.map((r) => ({
          label: r.name,
          icon: 'branch',
          action: () => onopen(r.id),
        })),
      ],
      { filter: true, filterPlaceholder: 'Filter repositories…', maxVisible: 12 },
    );
  }

  /** The "+N" menu: the open repos whose tabs don't fit; picking one makes it
   *  the active tab (always shown), so another may take its place here. */
  function openOverflow(e: MouseEvent): void {
    ctxMenu.show(
      e,
      hiddenRepos.map((r) => ({ label: r.name, hint: branchOf(r.id) ?? undefined, icon: 'branch', action: () => onopen(r.id) })),
      hiddenRepos.length > 8 ? { filter: true, filterPlaceholder: 'Filter open repositories…', maxVisible: 12 } : undefined,
    );
  }

  /** Tablist keys: Enter/Space open, Delete or Backspace closes (focus moves to
   *  the neighbour); ←/→ (Home/End, RTL-aware) move + open via the shared
   *  roving-tabindex handler; ⌥⇧←/→ moves the tab itself (the keyboard path
   *  for drag-to-reorder, as in shell/TabBar). */
  function onRepoTabKey(e: KeyboardEvent, id: string): void {
    if (e.altKey && e.shiftKey && !e.metaKey && !e.ctrlKey && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
      e.preventDefault();
      const rtl = getComputedStyle(e.currentTarget as Element).direction === 'rtl';
      moveTab(id, (e.key === 'ArrowRight') !== rtl ? 1 : -1);
    } else if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      onopen(id);
    } else if (e.key === 'Delete' || e.key === 'Backspace') {
      e.preventDefault();
      const ids = openRepos.map((r) => r.id);
      const i = ids.indexOf(id);
      const next = ids[i + 1] ?? ids[i - 1];
      git.closeRepoTab(id);
      if (next) {
        onopen(next);
        queueMicrotask(() => listEl?.querySelector<HTMLElement>(`[data-repo-id="${CSS.escape(next)}"]`)?.focus());
      }
    } else {
      onTabKey(e);
    }
  }

  /** Move a repo tab one place (in strip order) and keep focus on it. */
  function moveTab(id: string, dir: 1 | -1): void {
    const from = git.openRepoIds.indexOf(id);
    const to = from + dir;
    if (from < 0 || to < 0 || to >= git.openRepoIds.length) return;
    git.reorderRepoTab(id, to);
    void tick().then(() => listEl?.querySelector<HTMLElement>(`[data-repo-id="${CSS.escape(id)}"]`)?.focus());
  }

  /** The tab's context menu: "Move left / right" are the pointer-free way to
   *  reorder (also ⌥⇧←/→); they name the VISUAL direction, so in RTL "Move
   *  left" moves toward the end of the strip. */
  function tabMenu(e: MouseEvent, id: string): void {
    const rtl = getComputedStyle(e.currentTarget as Element).direction === 'rtl';
    const i = git.openRepoIds.indexOf(id);
    const canBack = i > 0;
    const canFwd = i >= 0 && i < git.openRepoIds.length - 1;
    const leftOk = rtl ? canFwd : canBack;
    const rightOk = rtl ? canBack : canFwd;
    ctxMenu.show(e, [
      ...(leftOk ? [{ label: 'Move left', hint: '⌥⇧←', action: () => moveTab(id, rtl ? 1 : -1) } as MenuItem] : []),
      ...(rightOk ? [{ label: 'Move right', hint: '⌥⇧→', action: () => moveTab(id, rtl ? -1 : 1) } as MenuItem] : []),
      ...(leftOk || rightOk ? [{ separator: true } as MenuItem] : []),
      { label: 'Close tab', icon: 'x', action: () => git.closeRepoTab(id) },
    ]);
  }

  // ── Drag-to-reorder (mirrors shell/TabBar) ───────────────────────────────
  let dragId = $state<string | null>(null);
  let dragOverId = $state<string | null>(null);

  function onDragStart(e: DragEvent, id: string): void {
    dragId = id;
    e.dataTransfer?.setData('text/plain', id);
    if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
  }
  function onDragOver(e: DragEvent, id: string): void {
    if (!dragId || id === dragId) return;
    e.preventDefault();
    if (e.dataTransfer) e.dataTransfer.dropEffect = 'move';
    dragOverId = id;
  }
  function onDragLeave(id: string): void {
    if (dragOverId === id) dragOverId = null;
  }
  function onDrop(e: DragEvent, id: string): void {
    e.preventDefault();
    if (!dragId || id === dragId) return;
    git.reorderRepoTab(dragId, git.openRepoIds.indexOf(id));
    dragId = null;
    dragOverId = null;
  }
  function onDragEnd(): void {
    dragId = null;
    dragOverId = null;
  }

  // ── Which tabs show, and their branch chips ──────────────────────────────
  // Measured, not counted: every tab at its natural width first. When the
  // names (the others down to ~120 px) don't fit beside the header's labelled
  // verbs, the active tab and then the others in strip order take the room
  // left beside the "+N" button, the rest go under it. Then the shown tabs
  // keep every branch, only the active one's, or none (repoTabFit.ts).
  // Re-measured when the strip or its header resizes, and when the tabs,
  // their branches or the active tab change.
  const GAP = 2;
  /** What the header's title, labelled verbs, view icons and ⋯ need: the tabs
   *  take the rest of the row. */
  const TOOLBAR_W = 660;
  /** Room kept for the "+N" button while some tabs are under it. */
  const OVERFLOW_W = 40;
  /** A tab other than the active one can shrink to about this (ellipsis). */
  const TAB_SHRUNK = 120;
  /** A tab's CSS min-width (.git-tab). */
  const MIN_TAB = 64;
  let moreEl = $state<HTMLButtonElement | null>(null);
  /** What the header row's other parts (title, the actions at their natural
   *  width, ⋯, padding and gaps) take now — never the room the tabs hold. */
  function othersWidth(row: HTMLElement): number {
    const rs = getComputedStyle(row);
    const kids = Array.from(row.children as HTMLCollectionOf<HTMLElement>).filter((k) => k.offsetWidth > 0 || k.classList.contains('ph-tabs-inline'));
    let w = parseFloat(rs.paddingInlineStart) + parseFloat(rs.paddingInlineEnd) + (parseFloat(rs.columnGap) || 0) * Math.max(0, kids.length - 1);
    for (const k of kids) {
      if (k.classList.contains('ph-tabs-inline')) continue;
      if (!k.classList.contains('ph-actions-wrap')) {
        w += k.offsetWidth;
        continue;
      }
      // The wrap grows into free room: add up what it holds (the actions'
      // content and ⋯) instead of its own width.
      const ws = getComputedStyle(k);
      w += parseFloat(ws.paddingInlineStart) + parseFloat(ws.paddingInlineEnd);
      const parts = Array.from(k.children as HTMLCollectionOf<HTMLElement>).filter((c) => c.offsetWidth > 0);
      w += (parseFloat(ws.columnGap) || 0) * Math.max(0, parts.length - 1);
      // The repo's state words yield to whole tabs (GitToolbar's data-want),
      // so they don't count; the verbs count with their labels even while
      // they show as icons, so the tabs never keep the room the labels need.
      const words = k.querySelector<HTMLElement>('.git-state');
      const labels = Array.from(k.querySelectorAll<HTMLElement>('.ph-actions .sr-only')).reduce((s, l) => s + l.scrollWidth + 4, 0);
      for (const c of parts) w += c.classList.contains('ph-actions') ? c.scrollWidth - (words?.offsetWidth ?? 0) + labels : c.offsetWidth;
    }
    return w;
  }
  function fitBranches(): void {
    const el = listEl;
    if (!el) return;
    // Natural widths, the hidden tabs shown too (CSS), branches and tabs at full size.
    el.style.maxWidth = '';
    el.setAttribute('data-branches', 'measure');
    const tabs = Array.from(el.querySelectorAll<HTMLElement>('.git-tab'));
    const measures = tabs.map((t) => {
      const chip = t.querySelector<HTMLElement>('.git-tab-branch');
      return { full: t.getBoundingClientRect().width + GAP, branch: chip ? chip.getBoundingClientRect().width + 6 : 0 };
    });
    const active = tabs.findIndex((t) => t.classList.contains('active'));
    const shrunk = measures.map((m, i) => (i === active ? m.full - m.branch : Math.min(m.full - m.branch, TAB_SHRUNK)));
    // Focus (with its word), + (and the focus-ring room around them); never the "+N" button itself.
    const word = stripEl?.querySelector<HTMLElement>('.git-focus-word');
    if (word && !focusIcon) focusLabelW = word.offsetWidth + 4 + 9;
    let chrome = (stripEl ? stripEl.scrollWidth - el.clientWidth : 0) - (moreEl?.offsetWidth ? moreEl.offsetWidth + GAP : 0) + 8 + (focusIcon ? focusLabelW : 0);
    const row = stripEl?.closest('.ph-tabs-inline')?.parentElement;
    // The tabs take what the rest of the row leaves, and leave the labelled
    // verbs at least TOOLBAR_W (they give way to icons only below that).
    let room = row ? row.clientWidth - Math.min(TOOLBAR_W, othersWidth(row)) - chrome : Infinity;
    // The active tab never goes under "+N": when even it alone is too wide it
    // ellipsizes, its name kept to ~80 px (the verbs give way first).
    const keep = active >= 0 ? active : 0;
    const keepName = tabs[keep]?.querySelector<HTMLElement>('.git-tab-name')?.scrollWidth ?? 0;
    const activeMin = tabs.length ? Math.min(shrunk[keep], shrunk[keep] - keepName + Math.min(keepName, 80)) : 0;
    // Decided from the labelled strip, so the word never flips back and forth.
    const icon = tabs.length > 0 && room < activeMin + (tabs.length > 1 ? OVERFLOW_W : 0);
    if (icon !== focusIcon) {
      focusIcon = icon;
      flushSync();
    }
    if (icon) {
      chrome -= focusLabelW;
      room += focusLabelW;
    }
    const shown = tabs.map(() => true);
    let tabsRoom = room;
    if (shrunk.reduce((a, b) => a + b, 0) > room) {
      // The "+N" button as it is now (its count's width), else an estimate.
      if (tabs.length > 1) tabsRoom = room - (moreEl?.offsetWidth ? moreEl.offsetWidth + GAP : OVERFLOW_W);
      let used = shrunk[keep];
      shown.fill(false);
      shown[keep] = true;
      for (let i = 0; i < tabs.length; i++) {
        if (i === keep) continue;
        // Whole (down to ~120 px), or the last one ellipsized into what is left.
        if (used + shrunk[i] <= tabsRoom || used + MIN_TAB <= tabsRoom) {
          shown[i] = true;
          used += shrunk[i];
        }
        if (used >= tabsRoom) break;
      }
    }
    const ids = tabs.map((t) => t.querySelector<HTMLElement>('[data-repo-id]')?.dataset.repoId ?? '');
    const off = ids.filter((_, i) => !shown[i]);
    if (off.join() !== hiddenIds.join()) {
      hiddenIds = off;
      flushSync();
    }
    // The shown tabs shrink (ellipsis) into their room, whole with every
    // branch when that fits, else fewer branches.
    el.style.setProperty('--git-active-min', `${Math.ceil(activeMin)}px`);
    if (Number.isFinite(tabsRoom)) el.style.maxWidth = `${Math.floor(Math.max(activeMin, tabsRoom))}px`;
    el.setAttribute('data-branches', 'fit');
    const vis = measures.filter((_, i) => shown[i]);
    const overflowing = el.scrollWidth > el.clientWidth + 0.5;
    el.setAttribute('data-branches', overflowing ? branchMode(vis, el.clientWidth + GAP, shown[active] ? shown.slice(0, active).filter(Boolean).length : -1) : 'all');
    if (!stripEl) return;
    // The room the strip needs (GitToolbar's verbs give way before the tabs
    // go below it) and, before the repo's state words may stay, the shown
    // tabs whole with their branches.
    const base = chrome + (off.length ? OVERFLOW_W : 0);
    stripEl.dataset.floor = String(Math.round(base + Math.max(activeMin, Math.min(tabsRoom, shrunk.reduce((s, w, i) => s + (shown[i] ? w : 0), 0)))));
    stripEl.dataset.want = String(Math.round(base + vis.reduce((s, m) => s + m.full, 0)));
  }
  let fitFrame = 0;
  function scheduleFit(): void {
    if (fitFrame) return;
    fitFrame = requestAnimationFrame(() => {
      fitFrame = 0;
      fitBranches();
    });
  }
  $effect(() => {
    const el = listEl;
    if (!el) return;
    const ro = new ResizeObserver(scheduleFit);
    ro.observe(el);
    // The row is content-sized, so its own size never says "there is room
    // again": watch what bounds it too — the header row and its siblings (the
    // actions shrinking frees room) and the header's style, where PageHeader
    // writes the tab cap (--ph-tabs-max).
    const header = el.closest('header');
    const row = el.closest('.ph-tabs-inline')?.parentElement ?? el.parentElement;
    if (row) {
      ro.observe(row);
      for (const child of Array.from(row.children)) ro.observe(child);
    }
    // The tabs take what the actions leave: their labels and words coming and
    // going never resize the (growing) wrap, so watch the verbs themselves.
    const acts = row?.querySelector(':scope > .ph-actions-wrap > .ph-actions');
    const watchActs = (): void => acts?.querySelectorAll(':scope > *, button').forEach((b) => ro.observe(b));
    watchActs();
    const mo = new MutationObserver(() => {
      watchActs();
      scheduleFit();
    });
    if (header) mo.observe(header, { attributes: true, attributeFilter: ['style'] });
    if (acts) mo.observe(acts, { childList: true, subtree: true, attributes: true, attributeFilter: ['class'] });
    scheduleFit();
    return () => {
      ro.disconnect();
      mo.disconnect();
      if (fitFrame) cancelAnimationFrame(fitFrame);
      fitFrame = 0;
    };
  });
  $effect(() => {
    void openRepos.map((r) => `${r.name}:${branchOf(r.id)}`).join();
    void selectedId;
    untrack(scheduleFit);
  });

  // Only the tab row scrolls; + and auto-fetch sit outside it so they are
  // never clipped. Keep the active tab in view when it changes (opened from
  // the picker, restored on load) — it may be off the scroller's edge.
  let listEl = $state<HTMLDivElement | null>(null);
  $effect(() => {
    const id = git.activeRepoId;
    if (!listEl || !id) return;
    const el = listEl.querySelector<HTMLElement>(`[data-repo-id="${CSS.escape(id)}"]`);
    el?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  });
</script>

<div class="git-tabs" class:embedded bind:this={stripEl}>
  {#if ontogglefocus && git.allRepos.length > 0}
    <!-- Focus is cross-repo (my PRs + my Jira work), so it is its own entry
         pinned before the repo tabs, never one of a repo's sub-tabs. -->
    <button
      class="git-focus"
      class:on={focus}
      aria-pressed={focus}
      title={focus ? 'Back to the open repository' : 'Focus: your pull requests and Jira work across repositories'}
      onclick={ontogglefocus}
    >
      <Icon name="zap" size={13} /><span class="git-focus-word" class:sr-only={focusIcon}>Focus</span>
    </button>
    {#if !focusIcon}<span class="git-focus-sep" aria-hidden="true"></span>{/if}
  {/if}
  <!-- The tablist must contain ONLY role="tab" children (ARIA
       aria-required-children), and it is the only part that scrolls: the
       + stays pinned after it, fully visible however
       many repos are open. -->
  <div class="git-tablist" role="tablist" aria-label="Open repositories" bind:this={listEl}><!-- ui-guards: allow — closable/draggable repo tabs (dirty dot, branch chip, close ×, drag reorder); keyboard model uses onTabKey -->
  {#each openRepos as r (r.id)}
    {@const branch = branchOf(r.id)}
    {@const label = repoTabLabel(r.name, branch)}
    {@const dirty = isDirty(r.id)}
    <!-- A tab's children are presentational, so the close button can't live
         inside role="tab" (axe nested-interactive): a presentation wrapper
         holds the tab button and the close button as siblings. The wrapper
         carries the drag-to-reorder handlers. -->
    <div
      class="git-tab"
      class:active={selectedId === r.id}
      class:off={hiddenIds.includes(r.id)}
      class:drag-over={dragOverId === r.id}
      role="presentation"
      draggable="true"
      ondragstart={(e) => onDragStart(e, r.id)}
      ondragover={(e) => onDragOver(e, r.id)}
      ondragleave={() => onDragLeave(r.id)}
      ondrop={(e) => onDrop(e, r.id)}
      ondragend={onDragEnd}
    >
      <button
        type="button"
        class="git-tab-main"
        role="tab"
        tabindex={git.activeRepoId === r.id || (!git.activeRepoId && r.id === openRepos[0]?.id) ? 0 : -1}
        aria-selected={selectedId === r.id}
        aria-label={dirty ? `${label}, uncommitted changes` : label}
        data-repo-id={r.id}
        title={`${label}${dirty ? ' · uncommitted changes' : ''}\n${r.path}`}
        onclick={() => onopen(r.id)}
        onkeydown={(e) => onRepoTabKey(e, r.id)}
        oncontextmenu={(e) => tabMenu(e, r.id)}
        onauxclick={(e) => {
          if (e.button === 1) {
            e.preventDefault();
            git.closeRepoTab(r.id);
          }
        }}
      >
        <span class="git-tab-name">{r.name}</span>
        {#if branch}
          <span class="git-tab-branch mono" aria-hidden="true">
            <Icon name="branch" size={12} /><span class="git-tab-branch-name">{branch}</span>
          </span>
        {/if}
        <!-- A word, not a dot; the open tab's WIP row counts them. -->
        {#if dirty && selectedId !== r.id}<span class="git-tab-word" aria-hidden="true">changed</span>{/if}
      </button>
      <button
        type="button"
        class="git-tab-close"
        tabindex="-1"
        title="Close {r.name}"
        aria-label="Close {r.name}"
        onclick={(e) => {
          e.stopPropagation();
          git.closeRepoTab(r.id);
        }}><Icon name="x" size={12} /></button
      >
    </div>
  {/each}
  </div>
  <!-- Kept mounted (CSS hides it at 0): a fit pass must not drop its keyboard focus. -->
  <button type="button" class="git-tab-more" class:none={hiddenRepos.length === 0} aria-haspopup="menu" aria-label="{hiddenRepos.length} more open {hiddenRepos.length === 1 ? 'repository' : 'repositories'}" title={hiddenRepos.map((r) => repoTabLabel(r.name, branchOf(r.id))).join('\n')} data-testid="git-tabs-overflow" bind:this={moreEl} onclick={openOverflow}>
    +{hiddenRepos.length}
  </button>
  <button class="git-tab-new" title="Open a repository" aria-label="Open a repository" onclick={openPicker}>
    <Icon name="plus" size={14} />
  </button>
</div>

<style>
  .git-tabs {
    display: flex;
    align-items: stretch;
    gap: 2px;
    padding: 6px 8px 0;
    border-bottom: 1px solid var(--border);
    /* The strip itself never scrolls or clips its buttons — only the tablist
       below does (it shrinks first: min-width 0). */
    min-width: 0;
    flex-shrink: 1;
  }
  .git-tablist {
    display: flex;
    align-items: stretch;
    gap: inherit;
    flex: 0 1 auto;
    min-width: 0;
    overflow-x: auto;
    scrollbar-width: none;
  }
  .git-tablist::-webkit-scrollbar {
    display: none;
  }
  .git-tab {
    display: flex;
    align-items: center;
    gap: 6px;
    /* Natural widths on desktop (a fixed cap truncated identities even when
       the header had hundreds of unused pixels); a row too narrow shrinks
       the others with an ellipsis, never the active one — below ~120 px
       the tabs that don't fit go under the "+N" menu (fitBranches). */
    flex-shrink: 1;
    min-width: 64px;
    max-width: none;
    padding: 6px 8px;
    padding-inline-start: 10px;
    border: 1px solid transparent;
    border-bottom: none;
    border-radius: var(--radius-s) var(--radius-s) 0 0;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    font-size: var(--fs-s);
    white-space: nowrap;
  }
  .git-tab:hover {
    background: var(--hover);
  }
  /* The role="tab" button: the wrapper keeps the tab chrome; this only lays
     out the dot, name and branch and takes the focus ring. */
  .git-tab-main {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    padding: 0;
    border: none;
    background: transparent;
    color: inherit;
    font: inherit;
    cursor: pointer;
    white-space: nowrap;
  }
  .git-tab-main:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
    border-radius: var(--radius-s);
  }
  .git-tab.active {
    /* Shrinks only when it alone is wider than the row's room (fitBranches). */
    flex-shrink: 1;
    min-width: var(--git-active-min, 64px);
    background: var(--surface-2);
    border-color: var(--border);
    color: var(--text);
  }
  /* Under the "+N" menu (fitBranches); shown again while it measures. */
  .git-tab.off {
    display: none;
  }
  .git-tablist:global([data-branches='measure']) .git-tab.off {
    display: flex;
  }
  .git-tab-more {
    display: inline-flex;
    align-items: center;
    flex-shrink: 0;
    padding-block: 4px;
    padding-inline: 6px;
    border: 1px solid transparent;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-s);
    font-weight: 500;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
    cursor: pointer;
  }
  .git-tab-more.none {
    display: none;
  }
  .git-tab-more:hover {
    background: var(--hover);
    color: var(--text);
  }
  .git-tab-more:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  /* Drop target while reordering — faint left beacon (matches TabBar). */
  .git-tab.drag-over {
    border-inline-start: 2px solid var(--accent);
  }
  .git-tab-word {
    min-width: 0;
    overflow: hidden;
    flex-shrink: 4;
    font-size: var(--fs-xs);
    color: var(--warning);
    font-weight: 600;
  }
  .git-tab-name {
    /* min-width:0 lets this flex item shrink so the ellipsis actually engages
       (flex default min-width:auto would otherwise refuse to clip the name). */
    min-width: 0;
    flex-shrink: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    font-weight: 500;
  }
  /* The repo name is the tab's identity, the branch is context: when a tab
     is constrained on mobile the branch gives way first (shrinks 4× faster), so "bo_common_ui" stays readable instead of
     "bo_co…" next to a full "feature/kyb-co…". Short branches ("main") are
     untouched. The full name + branch are in the tab's tooltip. */
  .git-tab-branch {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    min-width: 0;
    flex-shrink: 4;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    max-width: none;
  }
  /* Ellipsis needs a block-level text box: on the inline-flex chip itself the
     bare text node was cut mid-character ("release/5.02.4("). */
  .git-tab-branch-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .git-tab.active .git-tab-branch {
    color: var(--accent-text);
  }
  /* fitBranches(): the row would overflow — name-only tabs (the active one
     keeps its branch when that alone fits). */
  .git-tablist:global([data-branches='measure']) .git-tab,
  .git-tablist:global([data-branches='fit']) .git-tab {
    flex-shrink: 0;
  }
  .git-tablist:global([data-branches='none']) .git-tab-branch,
  .git-tablist:global([data-branches='active']) .git-tab:not(.active) .git-tab-branch {
    display: none;
  }
  .git-focus {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
    padding: 4px 8px;
    border: 1px solid transparent;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-s);
    font-weight: 500;
    cursor: pointer;
    white-space: nowrap;
  }
  .git-focus:hover {
    background: var(--hover);
    color: var(--text);
  }
  .git-focus.on {
    background: var(--accent-soft);
    border-color: var(--border);
    color: var(--accent-text);
  }
  .git-focus:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .git-focus-sep {
    align-self: center;
    flex-shrink: 0;
    width: 1px;
    height: 16px;
    margin-inline: 4px;
    background: var(--border);
  }
  /* Same look as the session TabBar's close (Icon x in a 16px box). */
  .git-tab-close {
    display: grid;
    place-items: center;
    flex-shrink: 0;
    width: 16px;
    height: 16px;
    border: none;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    padding: 0;
    border-radius: var(--radius-s);
  }
  .git-tab-close:hover {
    background: var(--border);
    color: var(--text);
  }
  .git-tab-new {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 28px;
    border: none;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    padding: 0 6px;
    border-radius: var(--radius-s);
    flex-shrink: 0;
  }
  .git-tab-new:hover {
    background: var(--hover);
    color: var(--accent-text);
  }
  .mono {
    font-family: var(--font-mono);
  }

  /* Embedded in the PageHeader bar: pill tabs centred in the 46px row instead
     of folder tabs sitting on their own border. */
  .git-tabs.embedded {
    align-items: center;
    padding: 0;
    border-bottom: none;
    min-width: 0;
    max-width: 100%;
    gap: 2px;
  }
  .embedded .git-tablist {
    align-items: center;
  }
  .embedded .git-tab {
    border: 1px solid transparent;
    border-radius: var(--radius-s);
    padding-block: 4px; padding-inline: 8px 6px;
  }
  .embedded .git-tab.active {
    background: var(--surface-2);
    border-color: var(--border);
  }
  .embedded .git-tab-new {
    height: 28px;
    min-width: 28px;
  }

  /* ── Mobile + tablet (≤1024px): the tab row scrolls horizontally with
     momentum — bump tap targets so tabs + the close ✕ + the + button are
     comfortable (+ is already pinned outside the scroller). ── */
  @media (max-width: 1024px) {
    .git-tabs {
      gap: 4px;
      padding: 6px 6px 0;
    }
    .git-tablist {
      -webkit-overflow-scrolling: touch;
      overscroll-behavior-x: contain;
    }
    .git-tab {
      max-width: 200px;
      padding-block: 8px; padding-inline: 12px 6px;
      font-size: var(--fs-m);
      flex-shrink: 0;
    }
    .git-tab-branch { max-width: 120px; }
    /* ≥40px touch hit area for the close ✕ — its onclick already
       stopPropagation()s, so tapping it never also activates the tab. */
    .git-tab-close {
      width: auto;
      height: auto;
      min-width: 40px;
      min-height: 40px;
    }
    .git-tab-new,
    .git-tab-more,
    .git-focus {
      min-width: 40px;
      min-height: 40px;
    }
  }
</style>
