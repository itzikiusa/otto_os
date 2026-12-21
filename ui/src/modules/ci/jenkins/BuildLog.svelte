<script lang="ts">
  import { isImeComposing } from '../../../lib/safeNum';
  import { formatNumber } from '../../../lib/intlCache';
  // The build's log (design §4): the structured view — stages → typed blocks
  // → lines, loaded lazily from the daemon's outline (log/logModel) and
  // virtualized (log/LogList) — or Raw, the untouched console, windowed the
  // same way. One toolbar row (§4.4); on a phone search, filter and download
  // sit in one bottom bar. Everything the person set here is kept per build
  // (log/logViewState): mode, open stages and blocks, the scroll position as a
  // line anchor, find text and hit, filters, timestamps.
  import { untrack, type Snippet } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { openExternal } from '../../../lib/external';
  import {
    formatAnsiFreeExcerpt,
    resolveLogSourceBinding,
  } from '../p5InsightsModel';
  import { toastError } from '../../../lib/toastError';
  import LogNotices from './LogNotices.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import type { JenkinsLogStage } from '../../../lib/api/types';
  import { formatBytes, streamArtifactDownload } from './artifactDownload';
  import LogList, { type ScrollTarget } from './log/LogList.svelte';
  import LogRow, { type RowCtx } from './log/LogRow.svelte';
  import { logModelFor, releaseLog, type LogModel, filterKey } from './log/logModel.svelte';
  import { downloadName, type LogFilterQuery, type LogSource } from './log/logApi';
  import { anchorFor, buildFilterRows, buildRows, focusFold, foldAll, revealFolds, seekRow, siblingIds, stageChain, stepHit, type Row } from './log/logRows';
  import { getLogPrefs, getLogView, hasLogView, NO_FILTERS, patchLogView, setLogPrefs, type LogPrefs, type LogViewState } from './log/logViewState.svelte';

  interface Props {
    /** Which log (a Jenkins build's, a GitHub Actions job's): its routes, kept-state key and links. */
    source: LogSource;
    /** A stage picked in the stage graph (a step of a GitHub job): the log opens and shows it. */
    stage: { id: string | number; name: string } | null;
    /** builder jinput's approval card, shown in an input step's block. */
    inputCard?: Snippet<[Record<string, unknown>]>;
    /** Phone: the build's primary action (Review approval… / Rebuild… / Build…), first in the bottom bar. */
    phoneAction?: Snippet;
    /** The build waits for an input step: its log is read rarely. */
    paused?: boolean;
  }
  let { source, stage, inputCard, phoneAction, paused = false }: Props = $props();

  const KINDS: [string, string][] = [
    ['shell', 'Shell'], ['http', 'HTTP call'], ['loop', 'Loop'], ['json', 'JSON'], ['docker_build', 'Docker build'], ['docker_push', 'Docker push'],
    ['yaml', 'YAML'], ['file', 'File'], ['tests', 'Tests'], ['stack', 'Stack trace'], ['fields', 'Fields'], ['app_log', 'Application log'],
    ['git', 'Git'], ['input', 'Input'], ['k8s', 'Kubernetes / Helm'], ['echo', 'Echo'], ['plain', 'Plain'],
  ];
  const TIME_LABEL = { clock: 'Clock time', elapsed: 'Time since start', off: 'No timestamps' } as const;

  // ── state ────────────────────────────────────────────────────────────
  const key = $derived(source.key);
  // What the log's sections are called: "stage" (Jenkins) or "step" (a GitHub job).
  const part = $derived(source.part ?? 'stage');
  const Part = $derived(part[0].toUpperCase() + part.slice(1));
  let view = $state<LogViewState>(untrack(() => getLogView(key)));
  let saved = untrack(() => hasLogView(key));
  let prefs = $state<LogPrefs>(getLogPrefs());
  let model = $state.raw<LogModel>(untrack(() => logModelFor(source)));
  $effect.pre(() => {
    const k = key;
    untrack(() => {
      if (model.key !== k) {
        releaseLog(model);
        model = logModelFor(source);
        view = getLogView(k);
        saved = hasLogView(k);
        findText = view.find.text;
        landed = false;
      }
    });
  });
  const isPageActive = usePageActive();
  $effect(() => {
    const m = model;
    // Untracked: the first tick reads the model's outline synchronously, and a
    // tracked read would dispose the model (and stop its poller) when it lands.
    untrack(() => m.start());
    return () => {
      m.setPaused(false);
      releaseLog(m);
    };
  });
  $effect(() => model.setPaused(!isPageActive()));
  $effect(() => model.setSlow(paused));

  function patch(p: Partial<LogViewState>): void {
    Object.assign(view, p);
    patchLogView(key, p);
  }
  function setPrefs(p: Partial<LogPrefs>): void {
    prefs = setLogPrefs(p);
  }

  const phone = $derived(viewport.isPhone);
  const wrap = $derived(prefs.wrap ?? phone);
  // Timestamps: what the person chose for this build, else clock time (off on a phone).
  const time = $derived(view.time ?? (phone ? 'off' : 'clock'));
  let findOpen = $state(false);
  function openFind(): void {
    findOpen = true;
    queueMicrotask(() => findInput?.focus());
  }

  const outline = $derived(model.outline);
  const running = $derived(!!outline?.more);
  const raw = $derived(view.mode === 'raw');
  const filterQuery = $derived.by((): LogFilterQuery | null => {
    const f = view.filters;
    if (!f.errors && !f.warnings && f.stage === null && f.kind === null && !f.contains) return null;
    const stageNo = f.stage === null ? undefined : Number(f.stage);
    return { errors: f.errors || undefined, warnings: f.warnings || undefined, stage: stageNo, kind: f.kind ?? undefined, contains: f.contains || undefined, case: f.contains ? view.find.matchCase || undefined : undefined };
  });
  // The filter runs in the daemon: again when it changes or the log grew.
  $effect(() => {
    const q = filterQuery;
    if (!outline) return;
    untrack(() => {
      if (!q) {
        if (model.filter) void model.runFilter(null);
      } else if (model.filter?.key !== filterKey(q)) void model.runFilter(q);
    });
  });

  const rows = $derived.by((): Row[] => {
    const o = outline;
    if (!o || raw) return [];
    if (filterQuery) return model.filter ? buildFilterRows(o, model.filter) : [];
    return buildRows({ outline: o, pages: model.pages, bodies: model.bodies, forced: model.forced }, { all: view.all, folds: view.folds }, { steps: prefs.steps });
  });
  const count = $derived(raw ? (outline?.lines ?? 0) : rows.length);
  function rowAt(i: number): Row {
    return raw ? { t: 'body', key: `l${i}`, depth: 0, line: i, block: -1, body: { r: 'line', line: i } } : rows[i];
  }
  const keyOf = (i: number) => (raw ? i : rows[i].key);
  function estimate(i: number): number {
    if (raw) return 20;
    const r = rows[i];
    if (r.t === 'stage') return phone ? 44 : 29;
    if (r.t === 'block' || r.t === 'ctx' || (r.t === 'body' && r.fold)) return phone ? 44 : 26;
    return 20;
  }

  // ── search ───────────────────────────────────────────────────────────
  let findText = $state(untrack(() => view.find.text));
  let findTimer: ReturnType<typeof setTimeout> | undefined;
  let searchAllAttempts = $state(false);
  let notices = $state.raw<ReturnType<typeof LogNotices> | undefined>();
  const search = $derived(model.search);
  const hitLine = $derived(search && !search.loading ? (search.hits[view.find.hit]?.line ?? -1) : -1);

  function onFind(): void {
    clearTimeout(findTimer);
    findTimer = setTimeout(() => {
      const q = findText.trim();
      patch({ find: { text: q, matchCase: view.find.matchCase, hit: 0 } });
      void model.runSearch(q, view.find.matchCase).then(() => {
        if (model.search?.count) void goHit(0);
      });
      if (searchAllAttempts && source.crossAttemptSearch) {
        void notices?.search(q, view.find.matchCase);
      }
    }, 250);
  }
  $effect(() => () => clearTimeout(findTimer));
  function toggleCase(): void {
    patch({ find: { ...view.find, matchCase: !view.find.matchCase, hit: 0 } });
    void model.runSearch(view.find.text, view.find.matchCase);
    if (searchAllAttempts && source.crossAttemptSearch) {
      void notices?.search(view.find.text, view.find.matchCase);
    }
  }
  function toggleAllAttempts(): void {
    searchAllAttempts = !searchAllAttempts;
    if (searchAllAttempts && findText.trim() && source.crossAttemptSearch) {
      void notices?.search(findText.trim(), view.find.matchCase);
    } else if (!searchAllAttempts) {
      void notices?.search('', false);
    }
  }
  async function goHit(k: number): Promise<void> {
    const s = model.search;
    if (!s || !s.count) return;
    const n = stepHit(k, 0, s.count);
    const h = await model.hitAt(n);
    if (!h) return;
    patch({ find: { ...view.find, hit: n } });
    reveal(h.line, h.stage, h.block, true);
  }
  function onFindKey(e: KeyboardEvent): void {
    if (e.key === 'Enter' && !isImeComposing(e)) {
      e.preventDefault();
      clearTimeout(findTimer);
      if (findText.trim() !== (model.search?.q ?? '')) onFind();
      else void goHit(view.find.hit + (e.shiftKey ? -1 : 1));
    } else if (e.key === 'Escape' && findText) {
      e.stopPropagation();
      findText = '';
      onFind();
    }
  }
  let findInput = $state<HTMLInputElement | null>(null);
  /** ⌘F inside the log focuses its own find field (the daemon searches the whole log). */
  function findKey(el: HTMLElement) {
    const on = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        findInput?.focus();
        findInput?.select();
      }
    };
    el.addEventListener('keydown', on);
    return () => el.removeEventListener('keydown', on);
  }

  // ── where the view goes ─────────────────────────────────────────────
  let target = $state.raw<ScrollTarget | null>(null);
  let tv = 0;
  /** A line to reach once the rows that show it are loaded. */
  let pending: { line: number; offset: number; center: boolean } | null = null;
  let landed = false;

  /** Closing a build change can follow a window resize. Return to the
   *  original line even when the phone toolbar changed the viewport height. */
  export function restorePosition(anchor: { line: number; offset: number }) {
    if (!outline || !landed || (view.anchor?.line === anchor.line && view.anchor.offset === anchor.offset)) return;
    pending = { ...anchor, center: false };
    seek();
  }

  /** Open what holds `line` and scroll to it. */
  function reveal(line: number, stageNo: number, block: number, center: boolean): void {
    if (!outline) return;
    // Going somewhere stops following the end.
    if (running && view.follow) patch({ follow: false });
    if (!raw && !filterQuery) {
      const folds = revealFolds(outline, stageNo, block);
      if (Object.keys(folds).some((k) => view.folds[k] !== true)) patch({ folds: { ...view.folds, ...folds } });
      for (const s of [0, ...stageChain(outline, stageNo)]) void model.needPage(s, model.pages.get(s)?.next ?? 0);
    }
    pending = { line, offset: 0, center };
    seek();
  }
  /** Scroll toward the pending line; done once a row shows it (or nothing else will load). */
  function seek(): void {
    const p = pending;
    if (!p) return;
    if (raw) {
      target = { index: p.line, offset: p.offset, center: p.center, v: ++tv };
      pending = null;
      return;
    }
    const { index, there } = seekRow(rows, p.line);
    if (index < 0) return;
    // The line sits inside a closed fold of its block's body: open it, seek again.
    const r = rows[index];
    if (r.t === 'body' && r.fold && !r.fold.open && there) {
      patch({ folds: { ...view.folds, [r.fold.id]: true } });
      return;
    }
    target = { index, offset: rows[index].line === p.line ? p.offset : 0, center: p.center, v: ++tv };
    // A body still loading above would push the line down when it lands: seek again then.
    if (there && !rows.slice(0, index).some((r) => r.t === 'wait')) pending = null;
  }
  $effect(() => {
    void rows;
    untrack(seek);
  });

  let lastInitialSeq = 0;
  $effect(() => {
    const o = outline;
    const init = source.initialLine;
    if (!o || !init || init.seq === lastInitialSeq) return;
    lastInitialSeq = init.seq;
    untrack(() => {
      landed = true;
      reveal(Math.max(0, init.line - 1), init.stage ?? 0, init.block ?? -1, true);
    });
  });

  // Landing, once the outline is there: where the person left, else the
  // first error of a failed build, else the stage picked in the graph, else
  // the end of a running build (Follow) or the top.
  $effect(() => {
    const o = outline;
    if (!o || landed) return;
    untrack(() => {
      const anchor = saved ? view.anchor : null;
      // A finished log still downloading may hold its first error further on.
      if (!anchor && !o.first_error && !o.complete && !o.more) return;
      landed = true;
      if (view.find.text) void model.runSearch(view.find.text, view.find.matchCase);
      if (anchor) {
        pending = { line: anchor.line, offset: anchor.offset, center: false };
        for (const s of o.stages) if (view.folds[`s${s.id}`] && s.lines[0] <= anchor.line && anchor.line < s.lines[1]) void model.needPage(s.id, 0);
        seek();
      } else if (o.first_error && !o.more && o.result !== 'SUCCESS' && view.mode === 'structured') {
        reveal(o.first_error.line, o.first_error.stage, o.first_error.block, true);
      } else if (stage) {
        revealStage(stage.name);
      }
    });
  });

  // A stage picked in the stage graph after landing.
  let shownStage = untrack(() => stage?.id ?? null);
  $effect(() => {
    const s = stage;
    untrack(() => {
      if ((s?.id ?? null) === shownStage) return;
      shownStage = s?.id ?? null;
      if (s && outline) revealStage(s.name);
    });
  });
  function revealStage(name: string): void {
    const s = outline?.stages.find((x) => x.name === name);
    if (s) reveal(s.lines[0], s.id, -1, false);
  }

  const follow = $derived(running && view.follow);
  function jumpEnd(): void {
    if (count === 0) return;
    pending = null;
    target = { index: count - 1, v: ++tv };
    if (running) patch({ follow: true });
  }
  function onview(top: number, offset: number, atBottom: boolean, user: boolean): void {
    if (count === 0 || !landed) return;
    const a = raw ? { line: top, offset: Math.round(offset) } : anchorFor(rows, top, offset, estimate);
    if ((user || !pending) && (view.anchor?.line !== a.line || view.anchor.offset !== a.offset)) patch({ anchor: a });
    if (user) pending = null;
    if (user && running && view.follow !== atBottom) patch({ follow: atBottom });
  }

  // ── folds ────────────────────────────────────────────────────────────
  function toggle(row: Row, alt: boolean): void {
    const id = row.t === 'body' && row.fold ? row.fold.id : row.key;
    const open = row.t === 'stage' || row.t === 'block' ? row.open : row.t === 'body' && row.fold ? row.fold.open : false;
    const i = rows.indexOf(row);
    if (alt && i >= 0) patch({ folds: focusFold({ all: view.all, folds: view.folds }, id, siblingIds(rows, i)) });
    else patch({ folds: { ...view.folds, [id]: !open } });
    // Opening a row keeps it where it is: the anchor is its own row.
    if (i >= 0) target = null;
  }
  // Every row of a 1 M-line log open at once makes each frame rebuild a million
  // rows (measured: 150 ms frames, 680 MB heap on 104 MB): past this, stage by stage.
  const EXPAND_ALL_MAX_LINES = 100_000;
  function expandAll(open: boolean): void {
    if (open && (outline?.lines ?? 0) > EXPAND_ALL_MAX_LINES) {
      toasts.info('This log is too long to open everything at once', `${formatNumber(outline!.lines)} lines: open the stages you need, or use Find, Filter or Raw.`);
      return;
    }
    patch(foldAll(open));
  }

  // ── filters ──────────────────────────────────────────────────────────
  const filters = $derived(view.filters);
  function setFilter(p: Partial<typeof NO_FILTERS>): void {
    patch({ filters: { ...view.filters, ...p } });
  }
  const stageName = (id: string | null) => outline?.stages.find((s) => String(s.id) === id)?.name ?? '';
  const kindLabel = (k: string | null) => KINDS.find(([v]) => v === k)?.[1] ?? k ?? '';
  async function containsPrompt(): Promise<void> {
    const v = await confirmer.promptText('Show only the lines that contain this text (with each line’s stage and block for context).', {
      title: 'Only lines containing…',
      confirmLabel: 'Filter',
      initial: view.filters.contains,
      placeholder: 'Text',
    });
    if (v !== null) setFilter({ contains: v.trim() });
  }
  function stageItems(): MenuItem[] {
    const list = (outline?.stages ?? []).filter((s) => s.kind !== 'root');
    return list.map((s: JenkinsLogStage) => ({ label: `${'  '.repeat(Math.max(0, s.depth - 1))}${s.name}`, checked: filters.stage === String(s.id), action: () => setFilter({ stage: filters.stage === String(s.id) ? null : String(s.id) }) }));
  }
  function filterMenu(e: MouseEvent): void {
    ctxMenu.show(e, [
      { label: `Errors · ${outline?.errors ?? 0}`, checked: filters.errors, action: () => setFilter({ errors: !filters.errors }) },
      { label: `Warnings · ${outline?.warnings ?? 0}`, checked: filters.warnings, action: () => setFilter({ warnings: !filters.warnings }) },
      { separator: true },
      { label: filters.stage !== null ? `${Part}: ${stageName(filters.stage)}` : `By ${part}`, children: stageItems(), disabled: !outline?.stages.some((s) => s.kind !== 'root') },
      { label: filters.kind !== null ? `Block kind: ${kindLabel(filters.kind)}` : 'By block kind', children: KINDS.map(([k, l]) => ({ label: l, checked: filters.kind === k, action: () => setFilter({ kind: filters.kind === k ? null : k }) })) },
      { label: filters.contains ? `Containing “${filters.contains}”` : 'Only lines containing…', action: () => void containsPrompt() },
      ...(filterQuery ? [{ separator: true }, { label: 'Clear filters', icon: 'x', action: () => patch({ filters: { ...NO_FILTERS } }) }] : []),
    ]);
  }

  // ── download ─────────────────────────────────────────────────────────
  let dl = $state<{ ac: AbortController; loaded: number } | null>(null);
  /** The stage the reader is in (the top row's innermost stage). */
  const topStage = $derived.by(() => {
    const line = view.anchor?.line ?? 0;
    let best: JenkinsLogStage | undefined;
    for (const s of outline?.stages ?? []) if (s.kind !== 'root' && s.lines[0] <= line && line < s.lines[1]) best = s;
    return best;
  });
  async function download(q: LogFilterQuery, stageLabel?: string): Promise<void> {
    if (dl) return;
    const ac = new AbortController();
    dl = { ac, loaded: 0 };
    const filtered = !!(q.errors || q.warnings || q.kind || q.contains);
    try {
      await streamArtifactDownload(model.api.downloadPath(q), downloadName(source.stem, stageLabel, filtered), ac.signal, (p) => {
        if (dl?.ac === ac) dl = { ac, loaded: p.loaded };
      });
    } catch (e) {
      if (!ac.signal.aborted) toastError('Couldn’t download the log', e);
    } finally {
      if (dl?.ac === ac) dl = null;
    }
  }
  function downloadMenu(e: MouseEvent): void {
    const s = topStage;
    ctxMenu.show(e, [
      { label: 'Whole log', icon: 'download', action: () => void download({}) },
      { label: s ? `This ${part}: ${s.name}` : `This ${part}`, disabled: !s, title: s ? undefined : `Scroll into a ${part} first`, action: () => s && void download({ stage: s.id }, s.name) },
      { label: 'Filtered result', disabled: !filterQuery, title: filterQuery ? undefined : 'No filter is on', action: () => filterQuery && void download(filterQuery, filters.stage !== null ? stageName(filters.stage) : undefined) },
    ]);
  }

  function moreMenu(e: MouseEvent): void {
    ctxMenu.show(e, [
      { label: 'Wrap lines', checked: wrap, action: () => setPrefs({ wrap: !wrap }) },
      ...(part === 'stage' ? [{ label: 'Show pipeline steps', checked: prefs.steps, action: () => setPrefs({ steps: !prefs.steps }) }] : []),
      { label: `Timestamps: ${TIME_LABEL[time]}`, children: (['clock', 'elapsed', 'off'] as const).map((t) => ({ label: TIME_LABEL[t], checked: time === t, action: () => patch({ time: t }) })) },
      ...(phone
        ? [
            { separator: true },
            { label: 'Structured', checked: !raw, action: () => patch({ mode: 'structured' }) },
            { label: 'Raw', checked: raw, action: () => patch({ mode: 'raw' }) },
            ...(running ? [{ label: 'Follow', checked: view.follow, action: () => (view.follow ? patch({ follow: false }) : jumpEnd()) }] : []),
            { label: 'Expand all', icon: 'unfold', disabled: raw, action: () => expandAll(true) },
            { label: 'Collapse all', icon: 'fold', disabled: raw, action: () => expandAll(false) },
          ]
        : []),
      { separator: true },
      { label: 'Jump to first error', icon: 'warning', disabled: !outline?.first_error, action: () => { const f = outline?.first_error; if (f) reveal(f.line, f.stage, f.block, true); } },
      { label: 'Jump to end', icon: 'arrowDown', disabled: count === 0, action: jumpEnd },
      { label: 'Copy ANSI-free excerpt', icon: 'copy', disabled: count === 0, action: () => void copyAnsiFreeExcerpt() },
      { separator: true },
      { label: source.open.label, icon: 'external', action: () => void openExternal(source.open.url) },
    ]);
  }
  async function copyAnsiFreeExcerpt(): Promise<void> {
    if (!outline) return;
    const end = Math.min(outline.lines, Math.max(1, (view.anchor?.line ?? 0) + 120));
    const start = Math.max(0, end - 120);
    const lines = [];
    for (let i = start; i < end; i++) {
      const ln = model.line(i);
      if (!ln) continue;
      const stg = outline.stages.find((s) => i >= s.lines[0] && i < s.lines[1]);
      lines.push({
        timestamp: ln.ts ? new Date(ln.ts).toISOString() : undefined,
        stageLabel: stg?.name ?? 'build',
        rawText: ln.text,
      });
    }
    const excerpt = formatAnsiFreeExcerpt(resolveLogSourceBinding(source), lines);
    await copyWithToast(excerpt.text, 'ANSI-free log excerpt');
  }
  function cycleTime(): void {
    patch({ time: time === 'clock' ? 'elapsed' : time === 'elapsed' ? 'off' : 'clock' });
  }
  const activeFilters = $derived([filters.errors, filters.warnings, filters.stage !== null, filters.kind !== null, !!filters.contains].filter(Boolean).length);
  const filterLabel = $derived.by(() => {
    const f = filters;
    const parts = [f.errors && f.warnings ? 'Errors and warnings' : f.errors ? 'Errors only' : f.warnings ? 'Warnings only' : ''];
    if (f.stage !== null) parts.push(`${Part} ${stageName(f.stage)}`);
    if (f.kind !== null) parts.push(kindLabel(f.kind));
    if (f.contains) parts.push(`Containing “${f.contains}”`);
    return parts.filter(Boolean).join(' · ');
  });

  const ctx = $derived<RowCtx>({ time, start: outline?.stages[0]?.start_ms, q: model.search?.q ?? '', matchCase: view.find.matchCase, hitLine });
  const downloading = $derived(!!outline && !outline.complete && !outline.more);
  const filterCount = $derived(model.filter && !model.filter.loading ? model.filter.total : null);
</script>

{#snippet findField()}
  <div class="find">
    <Icon name="search" size={12} />
    <input bind:this={findInput} dir="auto" placeholder="Find in log" aria-label="Find in log" bind:value={findText} oninput={onFind} onkeydown={onFindKey} data-testid="jk-log-find" />
    {#if search && findText}
      <span class="count mono">{search.loading ? '…' : search.count ? `${view.find.hit + 1}/${formatNumber(search.count)}` : '0'}</span>
    {/if}
    {#if !phone}
      {#if search && findText}
        <button type="button" class="icon-btn" onclick={() => void goHit(view.find.hit - 1)} disabled={!search.count} aria-label="Previous match" title="Previous match (⇧↩)"><Icon name="chevronUp" size={12} /></button>
        <button type="button" class="icon-btn" onclick={() => void goHit(view.find.hit + 1)} disabled={!search.count} aria-label="Next match" title="Next match (↩)"><Icon name="chevronDown" size={12} /></button>
      {/if}
      <button type="button" class="icon-btn case" class:on={view.find.matchCase} onclick={toggleCase} aria-pressed={view.find.matchCase} aria-label="Match case" title="Match case">Aa</button>
      {#if source.crossAttemptSearch}
        <button
          type="button"
          class="chip-btn"
          class:on={searchAllAttempts}
          aria-pressed={searchAllAttempts}
          onclick={toggleAllAttempts}
          title="Search across all attempts of this revision"
          data-testid="jk-log-all-attempts"
        >
          All attempts
        </button>
      {/if}
    {/if}
  </div>
{/snippet}

{#snippet levelChips()}
  <button type="button" class="chip-btn" class:on={filters.errors} aria-pressed={filters.errors} onclick={() => setFilter({ errors: !filters.errors })} data-testid="jk-log-errors"><span class="dot danger"></span>Errors {outline?.errors ?? 0}</button>
  <button type="button" class="chip-btn" class:on={filters.warnings} aria-pressed={filters.warnings} onclick={() => setFilter({ warnings: !filters.warnings })}><span class="dot warning"></span>Warnings {outline?.warnings ?? 0}</button>
{/snippet}

{#snippet downloadButton()}
  {#if dl}
    <button type="button" class="btn small" onclick={() => dl?.ac.abort()} title="Cancel the download">{dl.loaded ? formatBytes(dl.loaded) : 'Downloading…'} · Cancel</button>
  {:else}
    <button type="button" class="icon-btn" onclick={downloadMenu} aria-haspopup="menu" aria-label="Download" title="Download the whole log, this {part} or the filtered result"><Icon name="download" size={phone ? 16 : 13} /></button>
  {/if}
{/snippet}

<div class="log" class:phone data-testid="jk-log" {@attach findKey}>
  {#if !phone}
    <div class="bar" role="toolbar" aria-label="Log">
      <div class="segmented" role="group" aria-label="Log view">
        <button type="button" class:active={!raw} aria-pressed={!raw} onclick={() => patch({ mode: 'structured' })} data-testid="jk-log-structured">Structured</button>
        <button type="button" class:active={raw} aria-pressed={raw} onclick={() => patch({ mode: 'raw' })} data-testid="jk-log-raw">Raw</button>
      </div>
      {@render findField()}
      {@render levelChips()}
      <button type="button" class="icon-btn" class:on={filters.stage !== null || filters.kind !== null || !!filters.contains} onclick={filterMenu} aria-haspopup="menu" aria-label="Filter" title="Filter: errors, warnings, a {part}, a block kind, lines containing…"><Icon name="filter" size={13} /></button>
      <span class="grow"></span>
      {#if outline}
        <span class="meta" data-testid="jk-log-count">
          {#if filterQuery}{filterCount === null ? 'Filtering…' : `${formatNumber(filterCount)} of ${formatNumber(outline.lines)} lines`}
          {:else}{formatNumber(outline.lines)} lines{/if}
          {#if downloading}· {formatBytes(outline.fetched)}{outline.total ? ` of ${formatBytes(outline.total)}` : ''}{/if}
        </span>
      {/if}
      {#if running}
        <button type="button" class="chip-btn" class:on={view.follow} aria-pressed={view.follow} onclick={() => (view.follow ? patch({ follow: false }) : jumpEnd())} title="Keep the end of the log in view">Follow</button>
      {/if}
      <button type="button" class="icon-btn" onclick={cycleTime} aria-label="Timestamps: {TIME_LABEL[time]}" title="Timestamps: {TIME_LABEL[time]}" class:on={time !== 'off'}><Icon name="clock" size={13} /></button>
      {#if !raw}
        <button type="button" class="icon-btn" onclick={() => expandAll(true)} aria-label="Expand all" title="Expand all"><Icon name="unfold" size={13} /></button>
        <button type="button" class="icon-btn" onclick={() => expandAll(false)} aria-label="Collapse all" title="Collapse all (⌥-click a row folds its siblings)"><Icon name="fold" size={13} /></button>
      {/if}
      {@render downloadButton()}
      <button type="button" class="icon-btn" onclick={moreMenu} aria-haspopup="menu" aria-label="More log options" title="More"><Icon name="more" size={14} /></button>
    </div>
  {:else if filterQuery}
    <div class="fbanner" data-testid="jk-log-filter-banner">
      <span class="grow">{filterLabel}{filterCount !== null ? ` · ${formatNumber(filterCount)} lines` : ''}</span>
      <button type="button" class="icon-btn" onclick={() => patch({ filters: { ...NO_FILTERS } })} aria-label="Clear filters" title="Clear filters"><Icon name="x" size={16} /></button>
    </div>
  {/if}

  {#if model.error && outline}
    <div class="stale"><LoadState what="the log" error={model.error} onretry={() => model.retry()} variant="compact" empty={false} /></div>
  {/if}
  <LogNotices
    bind:this={notices}
    {source}
    reconnectMarker={model.reconnectMarker}
    {searchAllAttempts}
    {findText}
    {reveal}
  />
  {#if !outline}
    {#if model.error}
      <LoadState what="the log" error={model.error} onretry={() => model.retry()} variant="compact" empty />
    {:else}
      <LoadState what="the log" loading variant="compact" empty rows={6} />
    {/if}
  {:else if filterQuery && model.filter?.error}
    <LoadState what="the filtered lines" error={model.filter.error} onretry={() => filterQuery && void model.runFilter(filterQuery)} variant="compact" empty />
  {:else if count === 0}
    <p class="none">
      {#if filterQuery}{model.filter?.loading ? 'Filtering…' : 'No lines match this filter.'} <button type="button" class="btn link small" onclick={() => patch({ filters: { ...NO_FILTERS } })}>Clear filters</button>
      {:else if outline.lines === 0 && (outline as { log_pending?: boolean }).log_pending}<span data-testid="jk-log-not-released">GitHub releases a job’s log when the job ends: it shows here as soon as GitHub has it.</span>
      {:else if outline.lines === 0}{running || downloading ? 'Nothing in the log yet.' : 'This build wrote nothing to its log.'}
      {:else}Loading…{/if}
    </p>
  {:else}
    <LogList {count} version={raw ? count : rows} key={keyOf} {estimate} {target} {follow} {onview} {wrap}>
      {#snippet row(i)}<LogRow row={rowAt(i)} {model} {ctx} ontoggle={toggle} {inputCard} />{/snippet}
    </LogList>
  {/if}

  {#if phone}
    {#if findOpen}
      <div class="chips" role="toolbar" aria-label="Find options">
        <button type="button" class="chip-btn" class:on={view.find.matchCase} aria-pressed={view.find.matchCase} onclick={toggleCase}>Aa Match case</button>
        {@render levelChips()}
        <button type="button" class="chip-btn" class:on={filters.stage !== null || filters.kind !== null || !!filters.contains} onclick={filterMenu} aria-haspopup="menu">More filters</button>
      </div>
      <div class="bottom" role="toolbar" aria-label="Find in log">
        {@render findField()}
        <button type="button" class="icon-btn" onclick={() => void goHit(view.find.hit - 1)} disabled={!search?.count} aria-label="Previous match" title="Previous match"><Icon name="arrowUp" size={16} /></button>
        <button type="button" class="icon-btn" onclick={() => void goHit(view.find.hit + 1)} disabled={!search?.count} aria-label="Next match" title="Next match"><Icon name="arrowDown" size={16} /></button>
        <button type="button" class="btn" onclick={() => (findOpen = false)}>Done</button>
      </div>
    {:else}
      <div class="bottom" role="toolbar" aria-label="Log tools">
        {#if phoneAction}<span class="action">{@render phoneAction()}</span>{:else}<span class="grow"></span>{/if}
        <button type="button" class="icon-btn" class:on={!!view.find.text} onclick={openFind} aria-label="Find in log" title="Find in log"><Icon name="search" size={16} /></button>
        <button type="button" class="icon-btn badge-host" class:on={!!filterQuery} onclick={filterMenu} aria-haspopup="menu" aria-label="Filter{activeFilters ? ` (${activeFilters} on)` : ''}" title="Filter">
          <Icon name="filter" size={16} />
          {#if activeFilters}<span class="count-at"><Badge tone="accent" label={String(activeFilters)} /></span>{/if}
        </button>
        {@render downloadButton()}
        <button type="button" class="icon-btn" onclick={moreMenu} aria-haspopup="menu" aria-label="More log options" title="More"><Icon name="more" size={16} /></button>
      </div>
    {/if}
  {/if}
</div>

<style>
  .log {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
    min-width: 0;
    background: var(--bg);
  }
  .bar,
  .bottom {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 12px;
    border-bottom: 1px solid var(--separator);
    min-width: 0;
  }
  .bottom {
    border-bottom: 0;
    border-top: 1px solid var(--separator);
    padding-block-end: max(4px, env(safe-area-inset-bottom));
  }
  .grow {
    flex: 1;
  }
  .segmented button {
    white-space: nowrap;
  }
  .find {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 24px;
    padding-block: 0;
    padding-inline: 8px 4px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
    min-width: 0;
  }
  .find:focus-within {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .find input {
    border: 0;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-s);
    inline-size: 160px;
    min-width: 0;
    outline: none;
  }
  .count {
    font-size: var(--fs-xs);
    white-space: nowrap;
  }
  .case {
    font-size: var(--fs-xs);
    font-weight: 600;
  }
  .on {
    color: var(--accent-text);
  }
  .chip-btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 24px;
    padding: 0 8px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: none;
    color: var(--text);
    font-size: var(--fs-xs);
    white-space: nowrap;
    cursor: pointer;
  }
  .chip-btn.on {
    border-color: var(--accent-text);
    background: var(--accent-soft);
  }
  .dot {
    inline-size: 7px;
    block-size: 7px;
    border-radius: 50%;
  }
  .dot.danger {
    background: var(--danger);
  }
  .dot.warning {
    background: var(--warning);
  }
  .meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .mono {
    font-family: var(--font-mono);
  }
  .none {
    margin: 0;
    padding: 8px 16px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .stale {
    padding: 4px 16px;
    border-bottom: 1px solid var(--separator);
  }
  /* Phone (design §3): the log gets the room; find, filter and download sit in one bottom bar; 44 px targets. */
  .fbanner {
    display: flex;
    align-items: center;
    gap: 8px;
    padding-inline: 12px 4px;
    background: var(--warning-soft);
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .chips {
    display: flex;
    gap: 6px;
    padding: 6px 12px;
    overflow-x: auto;
    border-top: 1px solid var(--separator);
  }
  .action {
    flex: 1;
    display: flex;
    min-width: 0;
  }
  .badge-host {
    position: relative;
  }
  .count-at {
    position: absolute;
    inset-block-start: 0;
    inset-inline-end: 0;
    pointer-events: none;
  }
  /* A phone's log controls take a finger (design §3: 44 px). */
  .phone :global(.icon-btn),
  .phone .chip-btn,
  .phone .segmented button,
  .phone .bottom :global(.btn) {
    min-block-size: 44px;
    min-inline-size: 44px;
  }
  .phone .bottom {
    overflow-x: auto;
  }
  .phone .find {
    flex: 1;
    height: 44px;
  }
  .phone .find input {
    inline-size: 100%;
    font-size: var(--fs-m);
  }
</style>
