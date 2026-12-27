<script lang="ts">
  import { announce } from '../../lib/announce.svelte';
  // Skills Lab → Skills. Every skill your agents can load, grouped by NAME —
  // one row per skill with a badge per copy (Library · Claude · Codex ·
  // Antigravity · Bundled) and a sync icon (in sync / drifted / one copy). The
  // list filters by category and source and searches name + description; the
  // detail pane (SkillDetail) opens on the last-viewed skill, else the first.
  //
  // Drift: library bodies arrive with the list; provider SKILL.md bodies are
  // fetched in the background (4 at a time) only for skills that exist in more
  // than one editable place, so the dots settle a moment after the list shows.
  import { untrack } from 'svelte';
  import type { BundledSkillView, LibrarySkill, ProviderSkillInfo } from '../../lib/api/types';
  import { skillLabApi } from '../../lib/api/skillLab';
  import { toasts } from '../../lib/toast.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { recallSelection, rememberSelection } from '../../lib/lastSelection';
  import { router } from '../../lib/router.svelte';
  import { skillsLabState } from '../../lib/stores/skillsLabState.svelte';
  import { installAllBundled as runInstallAll } from './bundledActions';
  import SyncStatus from './SyncStatus.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ProviderIcon from '../../lib/components/ProviderIcon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { cueSource } from '../../lib/liveCues';
  import { keepIfSame } from '../../lib/quietRead';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import SkillDetail, { type DetailTab } from './SkillDetail.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const NewSkillLazy = lazyComponent(() => import('./NewSkillModal.svelte'));
  import {
    bodyKey,
    categoryCounts,
    filterGroups,
    groupSkills,
    changedBodies,
    namesNeedingBodies,
    sourceCounts,
    sourceLabel,
    type SkillGroup,
    type SourceFilter,
    type VariantSource,
  } from './skillGroups';

  interface Props {
    onreview?: (name: string, source: string) => void;
    onevaluate?: (name: string, source: string) => void;
    /** Open one evaluation run in the Evaluator. */
    onopenrun?: (id: string) => void;
    /** Open one existing review in the Review tab. */
    onopenreview?: (id: string) => void;
  }
  let { onreview, onevaluate, onopenrun, onopenreview }: Props = $props();

  // ---- Data (restored from skillsLabState so switching tabs/pages preserves state) ----
  const initialBrowser = skillsLabState.browser;
  let library = $state.raw<LibrarySkill[]>(initialBrowser.library);
  let bundled = $state.raw<BundledSkillView[]>(initialBrowser.bundled);
  let providerSkills = $state.raw<ProviderSkillInfo[]>(initialBrowser.providerSkills);
  let loading = $state(!initialBrowser.loaded);
  let loadError = $state<string | null>(null);
  let partialError = $state<string | null>(null);
  let bodies = $state.raw<Record<string, string>>(initialBrowser.bodies);

  type CatalogSource = 'library' | 'bundled' | 'provider';
  const ALL_SOURCES: CatalogSource[] = ['library', 'bundled', 'provider'];
  const SOURCE_ERR_LABEL: Record<CatalogSource, string> = {
    library: 'your library',
    bundled: 'the bundled catalog',
    provider: 'the Claude / Codex / Antigravity skill folders',
  };
  let failedSources = $state.raw<CatalogSource[]>([]);
  let sourceErrorMsg = $state<Record<string, string>>({});
  // A partial retry only supersedes the reads it actually repeats.
  const sourceSeq: Record<CatalogSource, number> = { library: 0, provider: 0, bundled: 0 };

  function syncLoadStatus(): void {
    if (failedSources.length === 3 && library.length === 0 && bundled.length === 0 && providerSkills.length === 0) {
      loadError = sourceErrorMsg[failedSources[0]] ?? 'Couldn’t load skills';
      partialError = null;
    } else if (failedSources.length > 0) {
      loadError = null;
      const names = failedSources.map((s) => SOURCE_ERR_LABEL[s]).join(' or ');
      partialError = `Couldn’t read ${names} — those copies are missing from the list.`;
    } else {
      loadError = null;
      partialError = null;
    }
  }

  /** `quiet`: a refresh nobody asked for. A failed read keeps what is listed. */
  async function loadAll(targets: CatalogSource[] = ALL_SOURCES, quiet = false): Promise<void> {
    if (!quiet) {
      loadError = null;
      failedSources = failedSources.filter((s) => !targets.includes(s));
      syncLoadStatus();
    }
    // On a cold return, a faster bundled response must not pick its first
    // skill and overwrite a saved library or provider selection.
    const restoring = loading && !!recallSelection('skills-lab');
    let settledCount = 0;
    const tasks = targets.map(async (src) => {
      const seq = ++sourceSeq[src];
      try {
        if (src === 'library') {
          const v = await skillLabApi.listLibrary();
          if (seq !== sourceSeq[src]) return;
          library = keepIfSame(library, v);
          skillsLabState.browser.library = library;
        } else if (src === 'bundled') {
          const v = await skillLabApi.listBundled();
          if (seq !== sourceSeq[src]) return;
          bundled = keepIfSame(bundled, v);
          skillsLabState.browser.bundled = bundled;
        } else {
          const v = await skillLabApi.listProvider();
          if (seq !== sourceSeq[src]) return;
          providerSkills = keepIfSame(providerSkills, v);
          skillsLabState.browser.providerSkills = providerSkills;
        }
        if (quiet) failedSources = failedSources.filter((s) => s !== src);
        if (!restoring) {
          skillsLabState.browser.loaded = true;
          loading = false;
        }
      } catch (e) {
        if (seq !== sourceSeq[src] || quiet) return;
        sourceErrorMsg = { ...sourceErrorMsg, [src]: loadErrorText(e) };
        if (!failedSources.includes(src)) failedSources = [...failedSources, src];
      } finally {
        settledCount += 1;
        if (seq === sourceSeq[src]) {
          syncLoadStatus();
          if (settledCount === targets.length) loading = false;
        }
      }
    });
    await Promise.all(tasks);
    if (restoring && targets.length === ALL_SOURCES.length) {
      skillsLabState.browser.loaded = !loadError;
      loading = false;
    }
  }
  let retrying = $state(false);
  async function retryLoad(): Promise<void> {
    retrying = true;
    try {
      await loadAll(failedSources.length > 0 ? [...failedSources] : ALL_SOURCES);
    } finally {
      retrying = false;
    }
  }
  let started = false;
  $effect(() => {
    if (started) return;
    started = true;
    void loadAll();
  });

  // The library changed on another client: re-read it (this window's own writes reload above).
  // A review's fix agent edits the skill's files itself, so its review event counts too.
  useResourceSync({ kinds: ['skill'], source: cueSource({ skill_review_updated: 'skill' }), ignoreOwn: true, refetch: () => syncSkills(ALL_SOURCES) });

  // The agents' own skill folders change on disk (a CLI, an editor, an agent)
  // and nothing announces that: re-read them while this list is showing.
  const isPageActive = usePageActive();
  $effect(() => {
    const poll = pagePollWhileVisible(() => syncSkills(['provider']), { ms: 15_000, immediate: false }, isPageActive);
    return () => poll.stop();
  });
  async function syncSkills(targets: CatalogSource[]): Promise<void> {
    if (loading || !started) return;
    const before = providerSkills;
    await loadAll(targets, true);
    const stale = new Set(changedBodies(before, providerSkills).filter((k) => k in bodies));
    if (!stale.size) return;
    for (const k of stale) inflight.delete(k);
    bodies = Object.fromEntries(Object.entries(bodies).filter(([k]) => !stale.has(k)));
    skillsLabState.browser.bodies = bodies;
  }

  const groups = $derived(groupSkills(library, bundled, providerSkills, bodies));

  // Background drift check: fetch the provider bodies that have a copy to
  // compare against. Four in flight; each result lands in `bodies`. Unreadable
  // copies stay unset (never cached as `''`, which falsely diffed as deleted).
  let inflight = new Set<string>();
  let disposed = false;
  $effect(() => {
    if (loading) return;
    const need = namesNeedingBodies(groups, bodies).filter((n) => !inflight.has(bodyKey(n.source, n.name)));
    if (need.length === 0) return;
    const queue = [...need];
    for (const n of queue) inflight.add(bodyKey(n.source, n.name));
    const worker = async () => {
      for (let n = queue.shift(); n && !disposed; n = queue.shift()) {
        try {
          const p = await skillLabApi.getProvider(n.source, n.name);
          if (!disposed) landBody(bodyKey(n.source, n.name), p.body);
        } catch {
          // Leave unreadable copy unset in `bodies` so compare() retries and reports the real error.
        }
      }
    };
    void Promise.all([worker(), worker(), worker(), worker()]);
  });

  // Landed bodies are batched into ONE `bodies` write per ~150 ms: each write
  // regroups every skill and re-renders the list, so a per-body write (with an
  // O(N) object spread) made the drift check quadratic.
  let pendingBodies: Record<string, string> = {};
  let bodyFlush: ReturnType<typeof setTimeout> | null = null;
  function landBody(key: string, body: string): void {
    if (disposed) return;
    pendingBodies[key] = body;
    if (bodyFlush) return;
    bodyFlush = setTimeout(() => {
      bodyFlush = null;
      if (disposed) return;
      const batch = pendingBodies;
      pendingBodies = {};
      bodies = { ...bodies, ...batch };
      skillsLabState.browser.bodies = bodies;
    }, 150);
  }
  $effect(() => () => {
    disposed = true;
    if (bodyFlush) clearTimeout(bodyFlush);
  });

  // ---- Filters ----------------------------------------------------------------
  let query = $state(initialBrowser.query);
  let category = $state<string | null>(initialBrowser.category);
  let source = $state<SourceFilter>(initialBrowser.source);
  // `#/skills-eval/bundled` (and the old `#/settings/skills`) opens on the
  // bundled catalogue: the Bundled filter, with its install state summary.
  $effect(() => {
    if (router.parts[0] === 'skills-eval' && router.parts[1] === 'bundled') untrack(() => (source = 'bundled'));
  });
  const bundledInstalled = $derived(bundled.filter((b) => b.state !== 'not_installed').length);
  const bundledUpdates = $derived(bundled.filter((b) => b.state === 'update_available').length);
  /** ⋯ → Install all bundled skills (the category filter narrows it). */
  async function installAllBundled(): Promise<void> {
    const cat = category && bundled.some((b) => b.category === category) ? category : null;
    if (await runInstallAll(cat)) await loadAll();
  }
  let driftedOnly = $state(initialBrowser.driftedOnly);
  const matching = $derived(filterGroups(groups, { query }));
  const cats = $derived.by(() => {
    const counts = categoryCounts(filterGroups(matching, { source, driftedOnly }));
    if (category && !counts.some(([key]) => key === category)) counts.unshift([category, 0]);
    return counts;
  });
  // The four biggest categories as chips; the rest in a (clamped) ctxMenu so
  // the filter block stays two or three rows however many categories exist.
  const TOP_CATS = 4;
  const topCats = $derived(cats.slice(0, TOP_CATS));
  const moreCats = $derived(cats.slice(TOP_CATS));
  function moreCategories(e: MouseEvent): void {
    ctxMenu.show(
      e,
      moreCats.map(([c, n]) => ({
        label: `${c} · ${n}`,
        icon: category === c ? ('check' as const) : undefined,
        action: () => (category = category === c ? null : c),
      })),
      { filter: moreCats.length > 8 },
    );
  }
  const sourceMatches = $derived(filterGroups(matching, { category, driftedOnly }));
  const sources = $derived.by(() => {
    const counts = sourceCounts(sourceMatches);
    if (source !== 'all' && !counts.some(([key]) => key === source)) counts.unshift([source, 0]);
    return counts;
  });
  const driftedCount = $derived(matching.filter((g) => g.sync === 'drifted').length);
  const shown = $derived(filterGroups(groups, { query, category, source, driftedOnly }));
  const shownByCat = $derived.by(() => {
    const m = new Map<string, SkillGroup[]>();
    for (const g of shown) {
      const arr = m.get(g.category) ?? [];
      arr.push(g);
      m.set(g.category, arr);
    }
    return [...m.entries()];
  });
  const filtering = $derived(!!query.trim() || !!category || source !== 'all' || driftedOnly);
  function clearFilters(): void {
    query = '';
    category = null;
    source = 'all';
    driftedOnly = false;
  }

  // ---- Selection -----------------------------------------------------------
  let selName = $state<string | null>(initialBrowser.selName);
  let selSource = $state<VariantSource>(initialBrowser.selSource);
  let tab = $state<DetailTab>(initialBrowser.detailTab);
  $effect(() => {
    skillsLabState.browser.query = query;
    skillsLabState.browser.category = category;
    skillsLabState.browser.source = source;
    skillsLabState.browser.driftedOnly = driftedOnly;
    skillsLabState.browser.selName = selName;
    skillsLabState.browser.selSource = selSource;
    skillsLabState.browser.detailTab = tab;
  });
  let phoneDetail = $state(false);
  /** The open skill as last listed: it stays while its editor holds unsaved
   *  text, even when that copy was deleted in another window. */
  let held: SkillGroup | null = null;
  const selected = $derived.by(() => {
    const now = groups.find((g) => g.name === selName) ?? null;
    if (editorDirty && held?.name === selName && !now?.variants.some((v) => v.source === selSource)) return held;
    return (held = now);
  });
  const selectedGone = $derived(!!selected && !groups.includes(selected));
  /** Phone: back from the detail to the list (the page header's ‹ Skills). */
  async function back(): Promise<void> {
    if (!(await confirmLeave())) return;
    phoneDetail = false;
  }

  // Unsaved edits in the open skill's editor (reported up by SkillDetail).
  let editorDirty = $state(false);
  /** Ask before an action that would unmount the editor with unsaved edits
   *  (another skill, the page's Review / Evaluator tabs). */
  export async function confirmLeave(): Promise<boolean> {
    if (!editorDirty) return true;
    const ok = await confirmer.ask(`You have unsaved changes to ${selName ?? 'this skill'}. Leaving the editor discards them.`, { title: 'Discard unsaved changes?', danger: true, confirmLabel: 'Discard', cancelLabel: 'Keep editing' });
    if (ok) editorDirty = false;
    return ok;
  }

  function defaultSource(g: SkillGroup): VariantSource {
    return g.variants.find((v) => v.source === 'library')?.source ?? g.variants.find((v) => v.source !== 'bundled')?.source ?? g.variants[0].source;
  }
  async function pick(g: SkillGroup): Promise<void> {
    if (g.name === selName) {
      phoneDetail = true;
      return;
    }
    if (!(await confirmLeave())) return;
    select(g);
  }
  function select(g: SkillGroup, src?: VariantSource): void {
    selName = g.name;
    selSource = src && g.variants.some((v) => v.source === src) ? src : defaultSource(g);
    phoneDetail = true;
  }
  // Open on the last-viewed skill, else the first one listed.
  $effect(() => {
    if (loading || groups.length === 0 || editorDirty) return;
    if (selName && groups.some((g) => g.name === selName)) return;
    const last = recallSelection('skills-lab');
    const g = (last && groups.find((x) => x.name === last)) || shown[0] || groups[0];
    select(g);
    phoneDetail = false;
  });
  // A search / filter that hides the open skill moves the detail to the first
  // skill still listed — never a "pick one" pane beside a non-empty list. Not
  // while the editor holds unsaved edits (that would unmount it), and not on a
  // phone (the list is the screen there; the detail opens on a tap).
  $effect(() => {
    const list = shown;
    if (loading || list.length === 0 || editorDirty || viewport.navDrawer) return;
    if (selName && list.some((g) => g.name === selName)) return;
    untrack(() => {
      selName = list[0].name;
      selSource = defaultSource(list[0]);
    });
  });
  $effect(() => {
    if (selName) rememberSelection('skills-lab', selName);
  });
  // A copy that disappeared (deleted) falls back to the default copy.
  $effect(() => {
    if (selected && !selected.variants.some((v) => v.source === selSource)) selSource = defaultSource(selected);
  });

  // ---- New / import (the list pane's + and ⋯, ⌘K) ---------------------------
  let newOpen = $state(false);
  let newTemplate = $state<'blank' | 'bundled' | 'import'>('blank');
  function openNew(): void {
    newTemplate = 'blank';
    newOpen = true;
  }
  function openImport(): void {
    newTemplate = 'import';
    newOpen = true;
  }
  async function created(s: LibrarySkill): Promise<void> {
    newOpen = false;
    await loadAll();
    const g = groups.find((x) => x.name === s.name);
    if (g && (await confirmLeave())) {
      if (!shown.some(x => x.name === s.name)) clearFilters();
      select(g, 'library');
      tab = 'edit';
      toasts.success('Skill created', `${s.name} is in your library`);
      return;
    }
    toasts.success('Skill created', `${s.name} is in your library — kept your current draft open`);
  }

  async function changed(next?: { name: string; source: VariantSource }): Promise<void> {
    const name = selName, source = selSource;
    await loadAll();
    if (next && !disposed && !editorDirty && name === selName && source === selSource) {
      selName = next.name;
      selSource = next.source;
    }
  }
  async function deleted(): Promise<void> {
    // Reload FIRST, then clear: the open-on-a-skill effect above re-runs on the
    // cleared selection against the fresh list and lands on a neighbour instead
    // of re-picking the skill that was just deleted (or leaving a blank pane).
    const name = selName;
    await loadAll();
    if (disposed || name !== selName || editorDirty) return;
    selName = null;
    phoneDetail = false;
  }

  // ---- ⌘K ---------------------------------------------------------------------
  const pageActive = usePageActive();
  $effect(() => {
    if (!pageActive()) return;
    const g = selected;
    return registry.register('skills-lab', [
      { id: 'skills.new', title: 'New skill…', group: 'Skills Lab', keywords: 'create skill template', run: openNew },
      { id: 'skills.import', title: 'Import a skill package…', group: 'Skills Lab', keywords: 'zip upload skill', run: openImport },
      ...(g
        ? [
            { id: 'skills.review', title: `Review skill ${g.name}`, group: 'Skills Lab', keywords: 'multi-agent review', run: () => onreview?.(g.name, selSource) },
            { id: 'skills.evaluate', title: `Evaluate skill ${g.name}`, group: 'Skills Lab', keywords: 'eval score', run: () => onevaluate?.(g.name, selSource) },
          ]
        : []),
    ]);
  });

  // The list pane's ⋯ (after Hide Skills ⌘B). Install all is behind the same
  // settings-admin gate as the Settings → Skills section it replaced.
  function paneMenu(): MenuItem[] {
    return [
      { label: 'Import a skill (.zip)…', icon: 'download', action: openImport },
      ...(auth.can('settings', 'admin') ? [{ label: 'Install all bundled skills…', icon: 'box', action: () => void installAllBundled() } as MenuItem] : []),
    ];
  }

  // ---- List keyboard: ↑/↓ open the next skill (the unsaved-edit guard asks
  //      first); the list pane's own walk only moves focus --------------------
  let listEl = $state<HTMLElement | null>(null);
  function onListKey(e: KeyboardEvent): void {
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    const i = shown.findIndex((g) => g.name === selName);
    const n = e.key === 'ArrowDown' ? Math.min(shown.length - 1, i + 1) : Math.max(0, i - 1);
    if (n === i || !shown[n]) return;
    e.preventDefault();
    const target = shown[n];
    void pick(target).then(() => (listEl?.querySelector(`[data-name="${CSS.escape(selName ?? target.name)}"]`) as HTMLElement | null)?.focus());
  }

  function syncTitle(g: SkillGroup): string {
    switch (g.sync) {
      case 'in_sync':
        return `In sync across ${g.variants.length} copies`;
      case 'drifted':
        return ['Drifted', ...g.drift].join('\n');
      case 'single':
        return 'One copy';
      default:
        return 'Not compared';
    }
  }
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  $effect(() => { if (partialError) announce(partialError, { assertive: true }); });
</script>

<div class="browser" data-testid="skills-browser">
  {#if loadError}
    <LoadState what="skills" variant="page" loading={retrying} error={loadError} empty={true} onretry={retryLoad} />
  {:else if groups.length === 0 && (partialError || retrying)}
    <LoadState what="some skills" variant="page" loading={retrying} error={partialError} empty={true} onretry={retryLoad}>
      {#snippet errorActions()}
        <button class="btn ghost" onclick={openNew}>New skill…</button>
        <button class="btn ghost" onclick={openImport}>Import a .zip</button>
      {/snippet}
    </LoadState>
  {:else if !loading && groups.length === 0}
    <EmptyState
      variant="page"
      icon="zap"
      title="No skills yet"
      body="Skills are instruction packs that teach an agent a method — how to review a diff, write release notes, run a report. Create one, or import a package."
      actionLabel="New skill…"
      actionIcon="plus"
      onaction={openNew}
    >
      <button class="btn ghost" onclick={openImport}>Import a .zip</button>
    </EmptyState>
  {:else}
    <ListDetail module="skills-eval" pane="skills" name="Skills" open={phoneDetail && !!selected} onback={() => void back()} legacy={{ w: 'skills.listW' }}>
      {#snippet list()}
        <ListPane
          count={filtering ? undefined : groups.length}
          primary={{ icon: 'plus', label: 'New skill…', onclick: openNew, testid: 'new-skill' }}
          menu={paneMenu}
          loading={loading}
          testid="skills-list"
        >
          {#snippet searchRow()}
            <label class="search">
              <Icon name="search" size={14} />
              <input dir="ltr" type="search" placeholder="Filter skills…" bind:value={query} aria-label="Filter skills" />
              <span class="match-count" aria-live="polite">{#if filtering}{shown.length} of {groups.length}{/if}</span>
            </label>
          {/snippet}
          {#snippet filterRow()}
            <div class="chips">
              <div class="chip-group" role="group" aria-label="Filter by source">
                <button class="fchip" class:active={source === 'all'} aria-pressed={source === 'all'} onclick={() => (source = 'all')}>All <span class="n">{sourceMatches.length}</span></button>
                {#each sources as [s, n] (s)}
                  <button class="fchip" class:active={source === s} aria-pressed={source === s} onclick={() => (source = source === s ? 'all' : s)} title="Skills with a {sourceLabel(s)} copy">
                    {#if s === 'library'}<Icon name="book" size={12} />{:else if s === 'bundled'}<Icon name="box" size={12} />{:else}<ProviderIcon provider={s} size={12} />{/if}
                    {sourceLabel(s)} <span class="n">{n}</span>
                  </button>
                {/each}
                {#if driftedCount > 0 || driftedOnly}
                  <button class="fchip warn" class:active={driftedOnly} aria-pressed={driftedOnly} onclick={() => (driftedOnly = !driftedOnly)} title="Skills whose copies differ">
                    <SyncStatus state="drifted" /> <span class="n">{driftedCount}</span>
                  </button>
                {/if}
              </div>
              <div class="chip-group" role="group" aria-label="Filter by category">
                {#each topCats as [c, n] (c)}
                  <button class="fchip" class:active={category === c} aria-pressed={category === c} onclick={() => (category = category === c ? null : c)}>{c} <span class="n">{n}</span></button>
                {/each}
                {#if moreCats.length > 0}
                  <button class="fchip" class:active={!!category && !topCats.some(([c]) => c === category)} aria-haspopup="menu" onclick={moreCategories} title="More categories">
                    {category && !topCats.some(([c]) => c === category) ? category : `${moreCats.length} more`}
                    <Icon name="chevronDown" size={12} />
                  </button>
                {/if}
              </div>
            </div>
          {/snippet}
          {#if source === 'bundled' && bundled.length > 0}
            <p class="bundled-sum dim" data-testid="bundled-summary">{bundledInstalled} of {bundled.length} bundled skills installed{bundledUpdates ? ` · ${bundledUpdates} with an update` : ''}</p>
          {/if}
          {#if partialError}
            <LoadState what="some skills" variant="compact" error={partialError} onretry={() => void retryLoad()} />
          {/if}
          <div bind:this={listEl} data-testid="skill-list" onkeydown={onListKey} role="presentation">
            {#each shownByCat as [cat, items] (cat)}
              <div class="side-section" role="group" aria-label={cat}>
                {#if shownByCat.length > 1}<div class="side-section-head"><h3 class="ssh-title">{cat}</h3><span class="ssh-count">{items.length}</span></div>{/if}
                {#each items as g (g.name)}
                  {@const driftedSet = new Set(g.driftedSources)}
                  <div class="side-row" class:two-line={!!g.description} class:selected={g.name === selName}>
                    <button
                      type="button"
                      class="side-row-main"
                      data-side-row
                      aria-current={g.name === selName ? 'true' : undefined}
                      data-name={g.name}
                      data-testid="skill-row"
                      onclick={() => pick(g)}
                    >
                      <SyncStatus state={g.sync} compact title={syncTitle(g)} />
                      <span class="side-row-text">
                        <span class="side-row-title row-name" title={g.name}>{g.name}</span>
                        {#if g.description}<span class="side-row-meta" title={g.description}>{g.description}</span>{/if}
                      </span>
                      <!-- The sync state rides on the copies' label (after the name, so the
                           row still reads as the skill first). -->
                      <span class="side-row-trailing badges" role="img" aria-label="Copies in {g.variants.map((v) => sourceLabel(v.source)).join(', ')} · {syncTitle(g).split('\n')[0]}">
                        {#each g.variants as v (v.source)}
                          {@const isDrifted = driftedSet.has(v.source)}
                          <span class="src-tile" class:drift={isDrifted} title="{sourceLabel(v.source)}{isDrifted ? ' — differs' : ''}">
                            {#if v.source === 'library'}<Icon name="book" size={12} />{:else if v.source === 'bundled'}<Icon name="box" size={12} />{:else}<ProviderIcon provider={v.source} size={12} />{/if}
                          </span>
                        {/each}
                      </span>
                    </button>
                  </div>
                {/each}
              </div>
            {:else}
              <div class="no-match">
                <p class="dim">No skills match{query.trim() ? ` “${query.trim()}”` : ''}.</p>
                {#if filtering}<button class="btn small ghost" onclick={clearFilters}>Clear filters</button>{/if}
              </div>
            {/each}
          </div>
          {#snippet footer()}
            <span class="legend" aria-hidden="true">
              <SyncStatus state="in_sync" />
              <SyncStatus state="drifted" />
              <SyncStatus state="single" />
            </span>
          {/snippet}
        </ListPane>
      {/snippet}

      {#if selected}
        <SkillDetail
          group={selected}
          source={selSource}
          gone={selectedGone}
          {tab}
          wsId={ws.currentId ?? ''}
          libraryBody={library.find((l) => l.name === selected.name)?.body}
          bodyOf={(s) => bodies[bodyKey(s, selected.name)]}
          onsource={(s) => (selSource = s)}
          ontab={(t) => (tab = t)}
          onchanged={changed}
          ondeleted={deleted}
          onbody={(s, b) => (bodies = { ...bodies, [bodyKey(s, selected.name)]: b })}
          onreview={() => onreview?.(selected.name, selSource)}
          onevaluate={() => onevaluate?.(selected.name, selSource)}
          ondirty={(d) => (editorDirty = d)}
          {onopenrun}
          {onopenreview}
        />
      {:else if loading}
        <div class="pad"><Skeleton rows={6} height={28} announce={false} /></div>
      {/if}
    </ListDetail>
  {/if}
</div>

{#if newOpen}
  <LazyMount lazy={NewSkillLazy} what="the new skill form" quiet onerror={() => (newOpen = false)}
    props={{
      bundled,
      categories: cats.map(([c]) => c).filter((c) => c !== 'uncategorized'),
      taken: new Set(library.map((l) => l.name)),
      initial: newTemplate,
      onclose: () => (newOpen = false),
      oncreated: created,
    }} />
{/if}

<style>
  .match-count { font-size: var(--fs-s); color: var(--text-dim); white-space: nowrap; }
  .browser {
    height: 100%;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .pad {
    padding: 12px;
  }
  .search {
    display: flex;
    align-items: center;
    gap: 6px;
    height: 28px;
    padding: 0 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .search:focus-within {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  /* The focus ring is drawn on the .search wrapper (:focus-within above). */
  .search input {
    flex: 1;
    min-width: 0;
    border: none;
    background: transparent;
    color: var(--text);
    font: inherit;
    outline: none;
  }
  /* One filter row (design §3): the chips scroll sideways, never wrap. */
  .chips,
  .chip-group {
    display: flex;
    flex-wrap: nowrap;
    gap: 4px;
    flex: none;
  }
  .chips {
    overflow-x: auto;
    scrollbar-width: none;
    mask-image: linear-gradient(to right, var(--text) calc(100% - 24px), transparent);
  }
  .chips:dir(rtl) {
    mask-image: linear-gradient(to left, var(--text) calc(100% - 24px), transparent);
  }
  .chips:focus-within { mask-image: none; }
  .fchip {
    white-space: nowrap;
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 22px;
    padding: 0 8px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 500;
    cursor: pointer;
  }
  .fchip:hover {
    background: var(--hover);
    color: var(--text);
  }
  .fchip.active {
    background: var(--accent-soft);
    border-color: var(--accent-line);
    color: var(--text);
  }
  .fchip.warn {
    color: var(--warning);
  }
  .n {
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .badges {
    gap: 2px;
  }
  /* A copy's source icon tile (square) — not a status pill. */
  .src-tile {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 20px;
    height: 20px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .src-tile.drift {
    box-shadow: inset 0 0 0 1.5px var(--status-warn);
  }
  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
  }
  .no-match {
    padding: 16px 8px;
  }
  .bundled-sum {
    margin: 0;
    padding: 0 8px 6px;
    font-size: var(--fs-xs);
  }
  .no-match p {
    margin: 0 0 6px;
  }
  @media (pointer: coarse) {
    .fchip {
      min-height: var(--hit-min);
      padding-inline: 10px;
    }
  }
</style>
