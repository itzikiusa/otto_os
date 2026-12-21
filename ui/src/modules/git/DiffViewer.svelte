<script lang="ts">
  import { formatNumber } from '../../lib/intlCache'; import { loadErrorText } from '../../lib/loadError';
  import LoadState from '../../lib/components/LoadState.svelte';
  import DiffFileActions from './DiffFileActions.svelte';
  import DiffAiFindingCard from './DiffAiFindingCard.svelte';
  import PrDraftNotesBanner from './PrDraftNotesBanner.svelte';
  import PrOmittedFilesBanner from './PrOmittedFilesBanner.svelte';
  import { buildOmissionLedger, extractRevisionMismatch, isSelectedFileOnlyMode, manifestFromDiffResp, shouldAutoPrefetchNeighbors, shouldViewportLoadFile, type RevisionMismatchError } from './prLargeDiffLoader';
  import { aiOverlayCountForFile, aiOverlayForFile, buildAiOverlayIndex, createFileAiOverlayMatcher, type AiOverlayItem, type DiffAiOverlayData } from './diffAiOverlay';
  import { confirmReanchoredNote, fromNoteSide, loadUnpublishedNotes, noteLineNumber, noteMatchesCoordinates, sameHeadSha, purgeFallbackDraftsForNote, reanchorNotes, removeUnpublishedNote, removeUnpublishedNoteForHead, resolveComposerOpenText, saveUnpublishedNotes, syncComposerDraftNote, toNoteSide, upsertUnpublishedNote, type AnchorCandidate, type UnpublishedPrNote } from './prNoteAnchors';
  import { hasVisibleRenderedPatch } from './pr-head-follow';
  import { plural } from '../../lib/plural';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import { prCommentActions } from './pr-comment-ctx';
  import { isComposerSubmitKey, prCommentPostHint } from './gitUiHelpers';
  // Shared diff renderer (Changes / commit / PR views): unified or side-by-side, collapse,
  // highlight; PR mode adds threads, composer and a file tree + toolbar (lazy chunks).
  //
  // Variable-height virtual rows, lazy hunks and syntax highlighting keep
  // huge diffs proportional to the viewport. Collapse defaults are derived.
  import { tick, untrack, type Snippet } from 'svelte';
  import { isTestPath } from './testFiles';
  import { loadViewed, saveViewed, staleViewed } from './diff-viewed-store';
  import { prFeedKey, prFilesBridge, publishPrFiles } from './prFilesBridge.svelte';
  import { PrefetchScheduler, SEARCH_CAP, neighbours, searchPlan } from './diff-prefetch';
  import { lineWords, markWords, type WordRange } from '../../lib/diff/diff-words';
  import {
    composerDraftKey, dispatchDiffKeydown, fileNavDelta,
    lineTapRow, onComposerKeydown, revealComposer, stageErrorToast,
  } from './diff-dom';
  import { groupWindowRows } from './diffWindowGroups';
  import { buildBlockLayout, buildFileBlock, fileMatchesFast, hunkRowNear, shouldObserveDiffRow, type FileBlock } from './diffBlockLayout';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { codeWrap } from '../../lib/stores/codeWrap.svelte';
  import { PREF_HIDE_TESTS, PREF_SPLIT, fileStatus, readPref, writePref } from './diff-pr';
  const DiffPrToolbarLazy = lazyComponent(() => import('./DiffPrToolbar.svelte'));
  import { viewport } from '../../lib/stores/viewport.svelte';
  import './diff-pr.css';
  import type { DiffResp, FileDiff, DiffLine, Hunk, HunkOp, PrComment, StageHunkResp } from '../../lib/api/types';
  import { refocusRow } from '../../lib/diff/diffRowFocus';
  import { langFromPath, ensureHljs, onHljsLanguageLoaded } from '../../lib/hl';
  import { api, isAbortError } from '../../lib/api/client';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { router } from '../../lib/router.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { focusFirstField } from '../../lib/inlineEdit';
  import { gitBridge } from '../../lib/diff/gitBridge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import CommentThread from './CommentThread.svelte';
  import { localWs, prDiffCacheNearCap, prIgnoreWhitespace, setPrIgnoreWhitespace, type DiffFileLoader } from '../../lib/diff/diff-load';
  import {
    COLLAPSE_ALL_FILES, COLLAPSE_ALL_LINES, FILE_COLLAPSE_LINES,
    buildFileRows, filePatch, fileStat, findTextOf, indexComments,
    isGenerated, isOverlayRow, lineAnchor, needsHunks, prefetchable,
    type ComposerAt, type Row,
  } from '../../lib/diff/diff-model';
  import { findScroller } from '../../lib/diff/diff-virtual';
  import { readingLine } from '../../lib/diff/blameAnchor';
  import { carryViewState, carryViewed, unchangedPaths } from '../../lib/diff/diff-viewstate';
  import { registerFindProvider } from '../../lib/findProviders';
  import { DeferredHighlighter } from '../../lib/diff/diff-highlight.svelte';
  import { SvelteSet } from 'svelte/reactivity';
  interface Props {
    diff: DiffResp;
    prMode?: boolean;
    comments?: PrComment[];
    /** Post an inline comment. `side` is the diff side `line` counts on
     *  (`old` for a deleted row); `oldLine` is the row's old number when it
     *  has one (GitLab needs both for a context line). */
    onAddComment?: (
      path: string,
      line: number,
      body: string,
      anchor: { side: 'old' | 'new'; oldLine: number | null; oldPath?: string | null },
    ) => Promise<void>;
    /** Reply to an existing thread (works on resolved threads too). */
    onReplyComment?: (parentId: string, body: string) => Promise<void>;
    /** Resolve/reopen a thread on the provider. */
    onResolveComment?: (threadId: string, resolved: boolean) => Promise<void>;
    /** Repo this diff belongs to — enables the per-file ⋯ History/Blame menu. */
    repoId?: string;
    /**
     * WIP mode: per-hunk Stage/Unstage/Discard + line selection. `target` is the
     * diff this viewer is rendering, so the hunk indices the buttons send match
     * the raw diff the server rebuilds the patch from. Requires `repoId`.
     */
    wip?: {
      target: 'worktree' | 'staged';
      onapplied: (r: StageHunkResp, shown: DiffResp, path: string, target: string) => void;
      onbusy?: (busy: boolean) => void;
    };
    /**
     * Lazy hunks (see `diff-load.ts`): files the server sent without hunks
     * (`hunks_omitted` — summary mode or a response cap) are fetched through
     * this once expanded and near the viewport; `too_large` files offer
     * "Load anyway" (`full`). Without it such files show a note instead.
     */
    loadFile?: DiffFileLoader;
    /** Stable identity of what this diff shows (e.g. `repo#pr`). When set, a
     *  re-fetched diff with the same key keeps viewed marks, expansions and
     *  the open composer for paths that still exist (a push re-fetches). */
    stateKey?: string;
    /** Host actions before PR filters or after the local diff controls. */
    toolbarLead?: Snippet;
    /** PR mode: persist "Viewed" marks in localStorage under this key. A mark
     *  is pinned to the file's status + line counts (+ patch hash once loaded),
     *  so a push that changes the file drops it; an untouched one stays viewed. */
    viewedStorageKey?: string;
    /** Offer "Hide whitespace changes" (host loaders follow it; outside PR mode: the local switch, no hunk staging). */
    canIgnoreWs?: boolean;
    /** PR mode: inline AI review draft comments & persisted findings overlay (E-08). */
    aiOverlay?: DiffAiOverlayData;
    /** PR mode: head commit SHA of the diff being reviewed (anchors unpublished drafts). */
    diffHead?: string;
    /** PR mode: reload the PR diff when a provider revision mismatch is detected (OT-14.26). */
    onReloadDiff?: () => void;
    /** PR mode: reports whether at least one file patch is visibly rendered for `diffHead` (OT-14.01). */
    onPatchEvidence?: (headSha: string, hasRenderedPatch: boolean) => void;
  }
  let {
    diff, prMode = false, comments = [], onAddComment, onReplyComment, onResolveComment,
    repoId, wip, loadFile, stateKey, toolbarLead, viewedStorageKey, canIgnoreWs = false, aiOverlay, diffHead = '', onReloadDiff, onPatchEvidence,
  }: Props = $props();

  let showAiOverlay = $state(true);
  const aiIdx = $derived(prMode && aiOverlay ? buildAiOverlayIndex(aiOverlay.comments, aiOverlay.findings, aiOverlay.triage) : null);
  const aiCount = $derived(aiIdx?.total ?? 0);

  const commentActions = prCommentActions();

  /** Test files filtered out of rows, tree and counts — PR mode. */
  let hideTests = $state(readPref(PREF_HIDE_TESTS, false));
  const wrapLines = $derived(codeWrap.enabled); // soft-wrap long lines (desktop; ≤1024 always wraps)
  function toggleHideTests(): void { hideTests = !hideTests; writePref(PREF_HIDE_TESTS, hideTests); }
  function toggleWrap(): void { codeWrap.toggle(); }
  /** Whitespace-only changes left out (diff-load.ts; the host re-reads its diff). */
  let ignoreWs = $state(untrack(() => (prMode ? prIgnoreWhitespace() : localWs.get())));
  function toggleWs(): void { ignoreWs = !ignoreWs; (prMode ? setPrIgnoreWhitespace : localWs.set)(ignoreWs); }
  const wsNoStage = $derived(!prMode && canIgnoreWs && ignoreWs); // a -w patch can't be staged by hunk index
  const candidates = $derived(prMode && hideTests ? diff.files.filter((f) => !isTestPath(f.path)) : diff.files);
  const hiddenTests = $derived(diff.files.length - candidates.length);
  const commentedOnly = $derived(prMode && viewedStorageKey && prFilesBridge.commentedKey === prFeedKey(viewedStorageKey));
  const visibleFiles = $derived(commentedOnly ? candidates.filter((f) => commentCounts.has(f.path)) : candidates);
  let mode = $state<'unified' | 'split'>(readPref(PREF_SPLIT, false) ? 'split' : 'unified');
  $effect(() => writePref(PREF_SPLIT, mode === 'split')); // remembered per device, like wrap and whitespace
  let hlReady = $state(false), hlGen = $state(0);
  const hl = new DeferredHighlighter();
  // Minified/generated lines: the DOM only ever gets the first LINE_CUT chars
  // of a line until the user expands it — layout + measurement of a single
  // 200 KB text node (or 5 MB after "Load anyway") was a multi-hundred-ms task.
  const LINE_CUT = 10_000;
  const expandedLines = new SvelteSet<string>();
  function kb(n: number): string {
    return n >= 1024 * 1024 ? `${(n / 1024 / 1024).toFixed(1)} MB` : `${Math.max(1, Math.round(n / 1024))} KB`;
  }

  // ≤1024 (phone + tablet): side-by-side is unusable in the narrow width (two
  // code columns + 140-char lines either clip off-screen or wrap into an
  // unreadable mess), so we force the unified renderer and hide the toggle.
  // `mode` is left untouched so the user's choice is restored on a wider screen.
  const isMobile = $derived(viewport.isMobile);
  const effMode = $derived<'unified' | 'split'>(isMobile ? 'unified' : mode);

  // ── Per-diff view state (scoped to one `diff`; reloads with same `stateKey` carry unchanged files) ──
  interface ViewState {
    for: DiffResp | null; key: string | undefined; overrides: Record<string, boolean>; composer: ComposerAt | null;
    uncapped: Map<string, Set<number>>; loaded: Map<string, FileDiff>; errors: Map<string, string>; full: Set<string>;
  }
  const freshState = (d: DiffResp | null): ViewState => ({
    for: d, key: stateKey, overrides: {}, composer: null, uncapped: new Map(), loaded: new Map(), errors: new Map(), full: new Set(),
  });
  let vsRaw = $state.raw<ViewState>(freshState(null));
  const byPath = $derived(new Map(diff.files.map((f) => [f.path, f])));
  const sameKey = (k: string | undefined): boolean => stateKey !== undefined && k === stateKey;
  const vs: ViewState = $derived(
    vsRaw.for === diff ? vsRaw : sameKey(vsRaw.key)
      ? { ...freshState(diff), ...carryViewState(vsRaw, unchangedPaths(vsRaw.for, diff), wip ? byPath : undefined) }
      : freshState(diff),
  );
  let keepComposerText = false;
  let reanchorToasted: ComposerAt | null = null;
  $effect(() => {
    const prev = vsRaw;
    if (prev.for === diff || !prev.composer || vs.composer || !sameKey(prev.key)) return;
    if (!byPath.has(prev.composer.path) || reanchorToasted === prev.composer) return;
    if (untrack(() => composerText).trim() !== '') {
      reanchorToasted = prev.composer;
      if (prMode && stateKey) { composerText = ''; } else { keepComposerText = true; }
      toasts.info('File changed — re-anchor your comment', `${prev.composer.path} changed with the new push. Your text is kept; open the comment on the line you mean.`);
    }
  });
  function patchVs(p: Partial<ViewState>, d: DiffResp = diff): void { if (d === diff) vsRaw = { ...vs, ...p, for: d, key: stateKey }; }

  let viewedRaw = $state.raw<{ for: DiffResp | null; key: string | undefined; v: Set<string> }>({ for: null, key: undefined, v: new Set() });
  const viewed = $derived(
    viewedRaw.for === diff ? viewedRaw.v : sameKey(viewedRaw.key) ? carryViewed(viewedRaw.v, unchangedPaths(viewedRaw.for, diff))
      : prMode && viewedStorageKey ? loadViewed(viewedStorageKey, diff.files) : new Set<string>(),
  );

  let composerText = $state('');
  let composerBusy = $state(false);
  const composerDrafts = new Map<string, string>();
  let unpublishedNotes = $state.raw<UnpublishedPrNote[]>([]);
  $effect(() => { unpublishedNotes = loadUnpublishedNotes(prMode ? stateKey : undefined); });
  const diffWithLoaded = $derived(vs.loaded.size === 0 ? diff : { ...diff, files: diff.files.map((f) => vs.loaded.get(f.path) ?? f) });
  let revisionMismatch = $state<RevisionMismatchError | null>(null);
  $effect(() => { void diff; void diffHead; revisionMismatch = null; composerDrafts.clear(); });
  const omissionLedger = $derived(prMode ? buildOmissionLedger(manifestFromDiffResp(diff, diffHead), vs.loaded) : null);
  const reanchoredNotes = $derived(prMode && unpublishedNotes.length > 0 ? reanchorNotes(unpublishedNotes, diffWithLoaded, diffHead || null) : []);
  function setUnpublishedNotes(next: UnpublishedPrNote[]): void { unpublishedNotes = next; if (prMode) saveUnpublishedNotes(stateKey, next); }
  $effect(() => {
    const c = vs.composer;
    if (!c) return;
    if (!prMode || !stateKey) {
      const k = composerDraftKey(stateKey, c, diffHead);
      if (composerText) composerDrafts.set(k, composerText); else composerDrafts.delete(k);
      return;
    }
    const next = syncComposerDraftNote({ notes: untrack(() => unpublishedNotes), prKey: stateKey, headSha: untrack(() => diffHead), file: untrack(() => vs.loaded.get(c.path) ?? byPath.get(c.path)), composer: c, body: composerText });
    if (next) setUnpublishedNotes(next);
  });
  function confirmNoteAnchor(note: UnpublishedPrNote, cand: AnchorCandidate, openAfter = false): void {
    const updated = confirmReanchoredNote(note, cand, diffHead || null);
    setUnpublishedNotes(upsertUnpublishedNote(removeUnpublishedNote(unpublishedNotes, note.id), updated));
    if (!openAfter) return;
    const side = fromNoteSide(cand.side), line = noteLineNumber(cand);
    if (line === null) return;
    composerText = updated.body;
    patchVs({ composer: { path: cand.path, oldLine: cand.old_line, newLine: cand.new_line, line, side } });
    void scrollToFile(cand.path, line, side);
  }

  // ── Search: one debounced pass per term ──────────────────────────────────
  let rawSearch = $state('');
  let search = $state('');
  $effect(() => {
    const val = rawSearch;
    const t = setTimeout(() => (search = val.trim().toLowerCase()), 200);
    return () => clearTimeout(t);
  });
  /** Files matching the search (null = no search). ONE scan per term; the nav
   *  rows and dirs below only do Set lookups (the old code rescanned every
   *  subtree for every directory level on every keystroke). */
  const matchSet = $derived.by(() => {
    if (!search) return null;
    const s = new Set<string>();
    for (const f of visibleFiles) if (fileMatchesFast(vs.loaded.get(f.path) ?? f, search)) s.add(f.path);
    return s;
  });
  const filteredFiles = $derived(matchSet ? visibleFiles.filter((f) => matchSet.has(f.path)) : visibleFiles);
  const matchCount = $derived(filteredFiles.length);

  $effect(() => { void ensureHljs().then(() => (hlReady = true)).catch(() => {}); });
  $effect(() => onHljsLanguageLoaded(() => { langCache.clear(); hlGen += 1; }));

  // ── Stats + collapse defaults (derived — never an after-render effect) ────
  const totals = $derived.by(() => {
    if (!search && !commentedOnly && hiddenTests === 0 && diff.total_added != null && diff.total_deleted != null) {
      return { add: diff.total_added, del: diff.total_deleted };
    }
    let add = 0;
    let del = 0;
    for (const f of filteredFiles) {
      const s = fileStat(f);
      add += s.add;
      del += s.del;
    }
    return { add, del };
  });
  const collapseAll = $derived(
    diff.files.length > COLLAPSE_ALL_FILES || totals.add + totals.del > COLLAPSE_ALL_LINES,
  );
  /** PR mode opens on a collapsed file list (T3/GitHub style) past this many files. */
  const PR_COLLAPSED_FILES = 5;
  function defaultCollapsed(f: FileDiff): boolean {
    if (collapseAll || (typeof selectedFileMode !== 'undefined' && selectedFileMode) || isGenerated(f.path)) return true;
    if (prMode && (diff.files.length > PR_COLLAPSED_FILES || viewed.has(f.path))) return true;
    const s = fileStat(f);
    return diff.files.length > 1 && s.add + s.del > FILE_COLLAPSE_LINES; // the only file opens whatever its size (G-111)
  }
  function isCollapsed(f: FileDiff): boolean {
    return vs.overrides[f.path] ?? defaultCollapsed(f);
  }
  let reading = $state<string | null>(null);
  const reader = $derived(viewport.navDrawer && reading && visibleFiles.some((f) => f.path === reading && !isCollapsed(f)) ? reading : null);
  const selectedFileMode = $derived(isSelectedFileOnlyMode({ prMode, fileCount: diff.files.length, truncated: diff.truncated, reader }));
  function toggleCollapsed(f: FileDiff): void {
    if (prMode) {
      reading = isCollapsed(f) ? f.path : null;
      if (reading && viewport.navDrawer) { void clearSearchAndReveal(reading); return; }
    }
    patchVs({ overrides: { ...vs.overrides, [f.path]: !isCollapsed(f) } });
  }
  const allCollapsed = $derived(visibleFiles.every((f) => isCollapsed(f)));
  /** Files per frame for a chunked Expand / Collapse all. */
  const EXPAND_CHUNK = 150;
  let expandFrame = 0;
  $effect(() => () => {
    if (expandFrame) cancelAnimationFrame(expandFrame);
  });
  /**
   * Expand / collapse every file. On a big diff the change is applied in
   * chunks of EXPAND_CHUNK files per frame, starting from the file at the top
   * of the view and working outward, so the files on screen open in the first
   * frame and no single frame rebuilds the rows of all of them (a 1000-file PR
   * spent 300+ ms in one task). Scroll anchoring keeps the view put while the
   * files above it open.
   */
  function setAllCollapsed(v: boolean): void {
    if (expandFrame) cancelAnimationFrame(expandFrame);
    expandFrame = 0;
    const d = diff;
    const files = visibleFiles;
    if (files.length <= EXPAND_CHUNK) {
      const next: Record<string, boolean> = {};
      for (const f of files) next[f.path] = v;
      patchVs({ overrides: next });
      return;
    }
    const topRow = layout.rowAtIdx(layout.rowAt(view.top));
    const at = Math.max(0, topRow ? files.indexOf(topRow.file) : 0);
    // On-screen first, then below, then above (nearest first).
    const order = [...files.slice(at), ...files.slice(0, at).reverse()];
    let pos = 0;
    const step = () => {
      expandFrame = 0;
      if (d !== diff) return;
      const next = { ...vs.overrides };
      const end = Math.min(order.length, pos + EXPAND_CHUNK);
      for (; pos < end; pos++) next[order[pos].path] = v;
      patchVs({ overrides: next }, d);
      if (pos < order.length) expandFrame = requestAnimationFrame(step);
    };
    step();
  }

  // ── PR comments: indexed by path once per comment list ────────────────────
  const commentIdx = $derived(prMode ? indexComments(comments) : new Map());
  const commentCounts = $derived.by(() => {
    const m = new Map<string, number>();
    if (!prMode) return m;
    for (const c of comments) {
      if (c.path !== null) m.set(c.path, (m.get(c.path) ?? 0) + 1);
    }
    return m;
  });

  // ── Row model + block-level prefix index (memoized per file) ──────────────
  // Avoids flattening all 100k rows and rebuilding a full Fenwick tree on
  // every single file load: unchanged files reuse their exact FileBlock.
  let rowCache = new Map<string, FileBlock>();
  let rowCacheFor: DiffResp | null = null;
  let measured = new Map<string, number>();
  let measuredFor: DiffResp | null = null;
  let measuredMobile = false;
  let measureVersion = $state(0);
  const sameDeps = (a: unknown[], b: unknown[]) => a.every((x, i) => x === b[i]);
  const blocks = $derived.by(() => {
    const mob = isMobile;
    if (rowCacheFor !== diff) { rowCache = new Map(); rowCacheFor = diff; }
    if (measuredFor !== diff || measuredMobile !== mob) { measured = new Map(); measuredFor = diff; measuredMobile = mob; }
    const st = vs, split = effMode === 'split', canLoad = !!loadFile;
    const out: FileBlock[] = [], next = new Map<string, FileBlock>(), files = reader && !search ? filteredFiles.filter((f) => f.path === reader) : filteredFiles;
    for (let fi = 0; fi < files.length; fi++) {
      const file = files[fi], eff = st.loaded.get(file.path) ?? file, collapsed = st.overrides[file.path] ?? defaultCollapsed(file);
      const fc = prMode ? commentIdx.get(file.path) : undefined, composer = st.composer && st.composer.path === file.path ? st.composer : null;
      const uncapped = st.uncapped.get(file.path), loadError = st.errors.get(file.path), forceFull = st.full.has(file.path);
      const aiActive = showAiOverlay && aiIdx && aiOverlayCountForFile(aiIdx, file.path) > 0 ? aiIdx : null;
      const deps = [eff, collapsed, fi === 0, split, fc, uncapped, composer, loadError, forceFull, canLoad, aiActive];
      const hit = rowCache.get(file.path);
      const block: FileBlock = hit && sameDeps(hit.deps, deps)
        ? (hit.mob === mob ? hit : buildFileBlock(file.path, deps, hit.rows, mob, measured))
        : buildFileBlock(
            file.path,
            deps,
            buildFileRows({
              file, eff, collapsed, first: fi === 0, split, fc, uncapped, composer, loadError, forceFull, canLoad,
              aiForFile: aiActive ? aiOverlayForFile(aiActive, file.path) : undefined,
              aiForLine: aiActive ? createFileAiOverlayMatcher(aiActive, eff) : undefined,
            }),
            mob,
            measured,
          );
      next.set(file.path, block);
      out.push(block);
    }
    rowCache = next;
    return out;
  });
  const layout = $derived(buildBlockLayout(blocks));
  const hasRenderedPatch = $derived(
    diff.files.length === 0 || blocks.some((b) => hasVisibleRenderedPatch(b.rows, diff.files.length)),
  );
  $effect(() => {
    if (prMode) onPatchEvidence?.(diffHead, hasRenderedPatch);
  });

  /** Visible band of the diff body, in body coordinates. */
  let view = $state({ top: 0, h: 1200 });
  const OVERSCAN_PX = 800;
  const winRange = $derived.by(() => {
    void measureVersion;
    if (layout.n === 0) return '0:0';
    const start = layout.rowAt(view.top - OVERSCAN_PX);
    const end = Math.min(layout.n, layout.rowAt(view.top + view.h + OVERSCAN_PX) + 1);
    return `${start}:${end}`;
  });
  function parseRange(r: string): [number, number] {
    const c = r.indexOf(':');
    return [Number(r.slice(0, c)), Number(r.slice(c + 1))];
  }
  const pads = $derived.by(() => {
    void measureVersion;
    const [s, e] = parseRange(winRange);
    return { top: layout.offsetAt(s), bottom: Math.max(0, layout.total - layout.offsetAt(e)) };
  });

  const segs = $derived.by(() => {
    const [s, e] = parseRange(winRange);
    return groupWindowRows(layout.sliceRange(s, e), effMode);
  });

  const isOverlay = isOverlayRow;
  const overlays = $derived.by(() => {
    void measureVersion;
    return layout.collectOverlays();
  });
  /** In-flow placeholder height for an overlay row. */
  function spacerH(i: number): number {
    void measureVersion;
    return layout.heightAt(i);
  }

  // ── Viewport tracking: intersect the body with every clipping ancestor ────
  // (works whether the host pane, the page, or `.diff` itself on mobile
  // scrolls, and for hidden hosts: a 0-height band renders only overscan).
  let rootEl: HTMLDivElement | undefined = $state();
  let bodyEl: HTMLDivElement | undefined = $state();
  let clippers: HTMLElement[] = [];
  let clipBounds = { top: 0, bottom: 0, valid: false };
  function refreshClipBounds(): void {
    let top = 0, bottom = window.innerHeight;
    for (const c of clippers) { const r = c.getBoundingClientRect(); if (r.top > top) top = r.top; if (r.bottom < bottom) bottom = r.bottom; }
    const tb = prMode ? rootEl?.querySelector('.pr-toolbar')?.getBoundingClientRect() : undefined;
    if (tb && tb.bottom > top && tb.height > 0) top = tb.bottom;
    clipBounds = { top, bottom, valid: true };
  }
  let viewFrame = 0;
  function readView(): void {
    viewFrame = 0;
    const b = bodyEl;
    if (!b) return;
    if (!clipBounds.valid) refreshClipBounds();
    const br = b.getBoundingClientRect();
    const { top, bottom } = clipBounds;
    const next = { top: Math.round(top - br.top), h: Math.max(0, Math.round(bottom - top)) };
    if (next.top !== view.top || next.h !== view.h) view = next;
    captureAnchor(next.top);
  }
  // Scroll anchoring across row-model changes.
  let scrollAnchor: { key: string; i: number; delta: number } | null = null;
  function captureAnchor(top: number): void {
    if (layout.n === 0) { scrollAnchor = null; return; }
    const i = layout.rowAt(top);
    const r = layout.rowAtIdx(i);
    scrollAnchor = r ? { key: r.key, i, delta: top - layout.offsetAt(i) } : null;
  }
  $effect(() => {
    const l = layout;
    untrack(() => {
      const a = scrollAnchor;
      if (!a || !bodyEl) return;
      const idx = l.findRowKey(a.key, a.i);
      if (idx < 0) { captureAnchor(view.top); return; }
      const d = l.offsetAt(idx) + a.delta - view.top;
      scrollAnchor = { key: a.key, i: idx, delta: a.delta };
      if (Math.abs(d) < 1) return;
      const sc = activeScroller();
      if (sc) sc.scrollTop += d;
      else window.scrollBy(0, d);
      // Render the compensated window now, not a frame later.
      view = { top: view.top + d, h: view.h };
    });
  });
  function scheduleView(): void {
    if (!viewFrame) viewFrame = requestAnimationFrame(readView);
  }
  $effect(() => {
    void isMobile; void prMode;
    const b = bodyEl;
    if (!b) return;
    const list: HTMLElement[] = [];
    for (let p = b.parentElement; p && p !== document.documentElement; p = p.parentElement) {
      const oy = getComputedStyle(p).overflowY;
      if (oy !== 'visible') list.push(p);
    }
    clippers = list;
    clipBounds.valid = false;
    const onResize = () => {
      clipBounds.valid = false;
      scheduleView();
      if (rowRO && overlays.length > 0) {
        for (const [node] of observedRows) { rowRO.unobserve(node); rowRO.observe(node); }
      }
    };
    for (const c of list) c.addEventListener('scroll', scheduleView, { passive: true });
    window.addEventListener('scroll', scheduleView, { passive: true });
    window.addEventListener('resize', onResize);
    const ro = new ResizeObserver(onResize);
    ro.observe(b);
    for (const c of list) ro.observe(c);
    scheduleView();
    return () => {
      for (const c of list) c.removeEventListener('scroll', scheduleView);
      window.removeEventListener('scroll', scheduleView);
      window.removeEventListener('resize', onResize);
      ro.disconnect();
      if (viewFrame) cancelAnimationFrame(viewFrame);
      viewFrame = 0;
    };
  });

  /** The ancestor that actually scrolls right now (null ⇒ the page). */
  function activeScroller(): HTMLElement | null {
    const b = bodyEl;
    if (!b) return null;
    for (let p = findScroller(b); p; p = findScroller(p)) {
      if (p.scrollHeight > p.clientHeight + 1) return p;
    }
    return null;
  }

  // ── Row measurement ─────────────────────────────────────────────────────
  const rowMeta = new WeakMap<Element, { key: string; i: number }>();
  const rowRO =
    typeof ResizeObserver === 'undefined' ? null : new ResizeObserver((entries) => onMeasure(entries));
  $effect(() => () => rowRO?.disconnect());
  function onMeasure(entries: ResizeObserverEntry[]): void {
    const l = layout;
    const anchor = l.rowAt(view.top);
    let changed = false;
    let aboveDelta = 0;
    for (const e of entries) {
      const m = rowMeta.get(e.target);
      if (!m) continue;
      const h = e.borderBoxSize?.[0]?.blockSize ?? (e.target as HTMLElement).offsetHeight;
      if (!h) continue; // hidden host (e.g. an inactive tab) — keep the old value
      measured.set(m.key, h);
      const curH = l.heightAt(m.i);
      if (m.i >= l.n || l.rowAtIdx(m.i)?.key !== m.key || curH === h) continue;
      const delta = h - curH;
      if (m.i < anchor) aboveDelta += delta;
      l.addHeight(m.i, delta);
      changed = true;
    }
    if (!changed) return;
    // Rows above the visible band changed height: shift the scroll by the same
    // amount so what the user is looking at doesn't jump.
    if (Math.abs(aboveDelta) >= 1) {
      const sc = activeScroller();
      if (sc) sc.scrollTop += aboveDelta;
      else window.scrollBy(0, aboveDelta);
      view = { top: view.top + aboveDelta, h: view.h };
    }
    if (!measureFrame) {
      measureFrame = requestAnimationFrame(() => {
        measureFrame = 0;
        measureVersion++;
      });
    }
  }
  let measureFrame = 0;
  $effect(() => () => {
    if (measureFrame) cancelAnimationFrame(measureFrame);
    measureFrame = 0;
  });
  const observedRows = new Map<HTMLElement, boolean>();
  $effect(() => {
    const hasOverlays = overlays.length > 0;
    const w = wrapLines;
    const m = isMobile;
    if (!rowRO) return;
    for (const [node, isOv] of observedRows) {
      if (shouldObserveDiffRow({ wrapLines: w, isMobile: m, isOverlay: isOv, hasOverlays })) rowRO.observe(node);
      else rowRO.unobserve(node);
    }
  });
  function measure(node: HTMLElement, p: [string, number, boolean?]) {
    const isOv = !!p[2];
    rowMeta.set(node, { key: p[0], i: p[1] });
    observedRows.set(node, isOv);
    if (shouldObserveDiffRow({ wrapLines, isMobile, isOverlay: isOv, hasOverlays: overlays.length > 0 })) rowRO?.observe(node);
    return {
      update(q: [string, number, boolean?]) {
        const nextOv = !!q[2];
        rowMeta.set(node, { key: q[0], i: q[1] });
        observedRows.set(node, nextOv);
        if (shouldObserveDiffRow({ wrapLines, isMobile, isOverlay: nextOv, hasOverlays: overlays.length > 0 })) rowRO?.observe(node);
      },
      destroy() { observedRows.delete(node); rowRO?.unobserve(node); },
    };
  }

  // ── Lazy per-file hunks ──────────────────────────────────────────────────
  const MAX_LOADS = 4;
  const inflight = new Map<string, AbortController>();
  // A new diff (or unmount) aborts every fetch/highlight made for the old one.
  $effect(() => {
    void diff;
    return () => {
      for (const c of inflight.values()) c.abort();
      inflight.clear();
      prefetch.reset();
      hl.clear();
      expandedLines.clear();
    };
  });
  // Fetch the pending files that are inside the rendered window.
  $effect(() => {
    const [s, e] = parseRange(winRange);
    const l = layout;
    const lf = loadFile;
    if (!lf) return;
    untrack(() => {
      // Visible band (and below) first, the overscan above last: with only
      // MAX_LOADS in flight, the file the user is looking at — e.g. the target
      // of a nav jump — must not wait behind the ones above it.
      const vis = Math.min(Math.max(s, l.rowAt(view.top)), e);
      const canAutoLoad = (path: string) => shouldViewportLoadFile({ selectedFileMode, path, selectedPath: reading, explicitlyExpanded: vs.overrides[path] === false });
      for (let i = vis; i < e && i < l.n; i++) {
        const r = l.rowAtIdx(i);
        if (r?.kind === 'pending' && canAutoLoad(r.file.path)) startLoad(r.file, lf);
      }
      for (let i = s; i < vis && i < l.n; i++) {
        const r = l.rowAtIdx(i);
        if (r?.kind === 'pending' && canAutoLoad(r.file.path)) startLoad(r.file, lf);
      }
    });
  });
  // Finished loads land here and are committed together once per frame: each
  // commit rebuilds the row model + layout, so four files arriving in one
  // frame cost one rebuild, not four.
  let landed: { d: DiffResp; loaded: Map<string, FileDiff>; errors: Map<string, string> } | null = null;
  let landFrame = 0;
  $effect(() => () => {
    if (landFrame) cancelAnimationFrame(landFrame);
    landFrame = 0;
    landed = null;
  });
  function land(d: DiffResp, path: string, fd: FileDiff | null, err: string | null): void {
    if (!landed || landed.d !== d) landed = { d, loaded: new Map(), errors: new Map() };
    if (err === null) landed.loaded.set(path, fd as FileDiff);
    else landed.errors.set(path, err);
    if (!landFrame) {
      landFrame = requestAnimationFrame(() => {
        landFrame = 0;
        const batch = landed;
        landed = null;
        if (!batch || batch.d !== diff) return;
        const patch: Partial<ViewState> = {};
        if (batch.loaded.size) patch.loaded = new Map([...vs.loaded, ...batch.loaded]);
        if (batch.errors.size) patch.errors = new Map([...vs.errors, ...batch.errors]);
        patchVs(patch, batch.d);
        // A push that kept a file's +/− counts: the loaded patch is not the one marked viewed.
        const stale = prMode && viewedStorageKey && diff.whitespace_ignored !== true ? staleViewed(viewedStorageKey, diff.files, viewed, batch.loaded, byPath) : [];
        if (stale.length > 0) { const nextV = new Set(viewed); for (let i = 0; i < stale.length; i++) nextV.delete(stale[i]); viewedRaw = { for: diff, key: stateKey, v: nextV }; }
      });
    }
  }
  function startLoad(file: FileDiff, lf: DiffFileLoader): void {
    if (inflight.has(file.path) || inflight.size >= MAX_LOADS) return;
    // Landed but not committed yet (the next frame commits it).
    if (landed && landed.d === diff && (landed.loaded.has(file.path) || landed.errors.has(file.path))) return;
    const d = diff;
    const ctl = new AbortController();
    inflight.set(file.path, ctl);
    const done = () => {
      if (inflight.get(file.path) === ctl) inflight.delete(file.path);
      prefetch.pump();
    };
    const run = lf(file, { full: vs.full.has(file.path), signal: ctl.signal });
    // Visible beats prefetch: this load took the file (a shared fetch is
    // joined first, so dropping the prefetch never aborts it) and a slot.
    prefetch.drop(file.path);
    prefetch.yield();
    run.then(
      (fd) => {
        done();
        if (ctl.signal.aborted || d !== diff) return;
        // Nothing came back for this path: `hunks_omitted` keeps it reading
        // as "No diff available", not as an empty (looks-unchanged) body.
        land(d, file.path, fd ?? { ...file, hunks: [], hunks_omitted: true, too_large: false }, null);
      },
      (e: unknown) => {
        done();
        if (isAbortError(e) || ctl.signal.aborted || d !== diff) return;
        const mm = extractRevisionMismatch(e); if (mm) revisionMismatch = mm;
        land(d, file.path, null, loadErrorText(e));
      },
    );
  }
  function retryLoad(file: FileDiff): void {
    const errors = new Map(vs.errors);
    errors.delete(file.path);
    patchVs({ errors });
  }
  function loadAnyway(file: FileDiff): void {
    const full = new Set(vs.full);
    full.add(file.path);
    const loaded = new Map(vs.loaded);
    loaded.delete(file.path);
    patchVs({ full, loaded });
  }
  function showMore(file: FileDiff, hi: number): void {
    const uncapped = new Map(vs.uncapped);
    const s = new Set(uncapped.get(file.path));
    s.add(hi);
    uncapped.set(file.path, s);
    patchVs({ uncapped });
  }

  // ── PR composer ──────────────────────────────────────────────────────────
  // Keyed by the full (old_line, new_line) pair so a deleted row and an added
  // row that share a displayed line number (e.g. old 15 deleted + new 15
  // added) stay distinct. `line` is the number we post to.
  function gutterClick(path: string, line: DiffLine | null, keepOpen = false): void {
    if (!prMode || !onAddComment || !line) return;
    // A deleted row comments on the OLD side with its old number; every
    // other row on the new side (posting a deleted row's old number as a
    // new-side line landed on an unrelated line or 422'd).
    const a = lineAnchor(line);
    if (!a) return;
    const c = vs.composer;
    const same = c?.path === path && c.oldLine === line.old_line && c.newLine === line.new_line;
    if (same && keepOpen) return;
    const nextComposer: ComposerAt | null = same ? null : { path, oldLine: line.old_line, newLine: line.new_line, line: a.line, side: a.side };
    patchVs({ composer: nextComposer });
    if (!keepComposerText) {
      composerText = nextComposer ? resolveComposerOpenText({ prMode, stateKey, reanchored: reanchoredNotes, fallbackDrafts: composerDrafts, fallbackKey: composerDraftKey(stateKey, nextComposer, diffHead), composer: nextComposer, headSha: diffHead }) : '';
    }
    keepComposerText = false;
  }
  async function submitComment(): Promise<void> {
    const c = vs.composer;
    if (!c || !onAddComment || composerText.trim() === '') return;
    composerBusy = true;
    try {
      await onAddComment(c.path, c.line, composerText.trim(), { side: c.side, oldLine: c.oldLine, oldPath: diff.files.find((f) => f.path === c.path)?.old_path });
      composerDrafts.delete(composerDraftKey(stateKey, c, diffHead));
      if (prMode) setUnpublishedNotes(removeUnpublishedNoteForHead(unpublishedNotes, c.path, toNoteSide(c.side), c.oldLine, c.newLine, diffHead));
      if (vs.composer === c) {
        patchVs({ composer: null });
        composerText = '';
      }
    } finally {
      composerBusy = false;
    }
  }
  /** Touch: a tap on a line comments on it (diff-dom.ts says why not the gutter). */
  function onBodyTap(e: Event): void {
    const el = lineTapRow(e);
    const m = el ? rowMeta.get(el) : undefined;
    const r = m ? layout.rowAtIdx(m.i) : undefined;
    if (m && r?.key === m.key && r.kind === 'line' && !wip) gutterClick(r.file.path, r.line, true);
  }

  // ── Hunk / line staging (WIP mode) ─────────────────────────────────────────
  // One selection at a time, scoped to a single hunk: a patch is rebuilt from
  // ONE hunk server-side, so a cross-hunk selection has nowhere to go. Indices
  // are positions in `hunk.lines`, which is exactly how the server indexes the
  // raw diff body (markers excluded). Scoped to the diff it was made on.
  type Sel = { path: string; hunk: number; lines: Set<number>; anchor: number };
  let selRaw = $state.raw<{ for: DiffResp | null; s: Sel | null }>({ for: null, s: null });
  const sel = $derived(selRaw.for === diff ? selRaw.s : null);
  let applying = $state(false);

  function isSelected(path: string, hi: number, li: number): boolean {
    return sel !== null && sel.path === path && sel.hunk === hi && sel.lines.has(li);
  }

  /** Click = toggle one line; shift-click = the range from the last anchor.
   *  A range picks only the CHANGED lines in it — context lines can't be staged,
   *  and counting them made the button read "Stage 6 lines" for 3 changes. */
  function selectLine(e: MouseEvent, path: string, hi: number, li: number, line: DiffLine, hunkLines?: DiffLine[]): void {
    if (!wip || line.origin === 'context') return;
    const cur = sel !== null && sel.path === path && sel.hunk === hi ? sel : null;
    if (e.shiftKey && cur) {
      const [a, b] = cur.anchor <= li ? [cur.anchor, li] : [li, cur.anchor];
      const lines = new Set(cur.lines);
      for (let i = a; i <= b; i++) if (!hunkLines || hunkLines[i]?.origin !== 'context') lines.add(i);
      selRaw = { for: diff, s: { path, hunk: hi, lines, anchor: cur.anchor } };
      return;
    }
    const lines = cur ? new Set(cur.lines) : new Set<number>();
    if (lines.has(li)) lines.delete(li);
    else lines.add(li);
    selRaw = { for: diff, s: lines.size === 0 ? null : { path, hunk: hi, lines, anchor: li } };
  }

  /** "Stage hunk" → "Stage 4 lines" once lines inside THIS hunk are picked. */
  function selLabel(verb: string, path: string, hi: number): string {
    const n = sel !== null && sel.path === path && sel.hunk === hi ? sel.lines.size : 0;
    return n > 0 ? `${verb} ${plural(n, 'line')}` : `${verb} hunk`;
  }

  async function applyHunk(file: FileDiff, hi: number, hunk: Hunk, op: HunkOp): Promise<void> {
    if (!wip || !repoId || applying) return;
    const shown = diff, owner = wip, id = repoId;
    const picked =
      sel !== null && sel.path === file.path && sel.hunk === hi && sel.lines.size > 0
        ? [...sel.lines].sort((a, b) => a - b)
        : undefined;
    applying = true;
    try {
      if (op === 'discard') {
        const what = picked ? plural(picked.length, 'changed line') : 'this whole hunk';
        const ok = await confirmer.ask(
          `Discard ${what}? This rewrites the working file and cannot be undone from the file — a backup is kept in Recovery for 30 days.`,
          { title: picked ? 'Discard lines' : 'Discard hunk', confirmLabel: 'Discard', danger: true },
        );
        if (!ok) return;
        // The diff changed under the dialog: the pick and the hunk index may no
        // longer mean what the user confirmed. Re-pick instead of guessing.
        if (diff !== shown || !wip || repoId !== id || wip.target !== owner.target) {
          toasts.info('Diff changed', 'The file changed while you were confirming — nothing was discarded. Pick the lines again.');
          return;
        }
      }
      owner.onbusy?.(true);
      const r = await api.post<StageHunkResp>(`/repos/${id}/stage-hunk`, {
        path: file.path,
        hunk_index: hi,
        hunk_header: hunk.header,
        fingerprint: file.fingerprint,
        lines: picked,
        op,
        confirm: op === 'discard' ? true : undefined,
      });
      if (diff === shown) selRaw = { for: null, s: null };
      owner.onapplied(r, shown, file.path, owner.target);
      if (op === 'discard' && typeof window !== 'undefined') window.dispatchEvent(new CustomEvent('otto:git-worktree-discarded', { detail: { repoId: id, paths: [file.path] } }));
    } catch (e) {
      stageErrorToast(e);
    } finally {
      owner.onbusy?.(false);
      applying = false;
    }
  }

  /** File header ⋯ — History / Blame for the working-tree diff (`repoId` set; local HEAD is the revision). */
  function fileToolsMenu(e: MouseEvent, file: FileDiff, ideRoute: string | null): void {
    if (!repoId) return;
    ctxMenu.show(e, [
      ...(viewport.isMobile ? [
        { label: 'Copy path', icon: 'copy' as const, action: () => void copyWithToast(file.path, 'Path') },
        ...(ideRoute ? [{ label: 'Open in IDE', icon: 'ide' as const, action: () => router.go(ideRoute) }] : []),
      ] : []),
      { label: 'History', icon: 'note', action: () => gitBridge.openFileTool({ kind: 'history', repoId, path: file.path }) },
      { label: 'Blame', icon: 'note', action: () => gitBridge.openFileTool({ kind: 'blame', repoId, path: file.path, line: readingLine(layout.rowAtIdx(layout.rowAt(view.top + 1)), file) }) },
      { label: 'Copy as patch', icon: 'copy', disabled: !(vs.loaded.get(file.path) ?? file).hunks.length, action: () => void copyWithToast(filePatch(vs.loaded.get(file.path) ?? file), 'Patch') },
    ]);
  }

  // ── ⌘F over the whole diff (lib/findProviders.ts) ──────────────────────
  // The body mounts only the window (+800 px), so find-in-page searched one
  // screen of a 100k-line diff. It now searches the row model — every file,
  // hunk header and line of the expanded files — and reveals a match by an
  // index jump (as scrollToFile does), then highlights it in the mounted row
  // (gutters and stats are `data-find-skip`).
  $effect(() =>
    registerFindProvider({
      root: () => bodyEl ?? null,
      count: () => layout.n,
      text: (i) => { const r = layout.rowAtIdx(i); return r ? findTextOf(r) : ''; },
      reveal: async (i) => {
        const b = bodyEl;
        if (!b || i >= layout.n) return;
        const y = layout.offsetAt(i) + layout.heightAt(i) / 2;
        const sc = activeScroller();
        const br = b.getBoundingClientRect();
        if (sc) sc.scrollTop += br.top - sc.getBoundingClientRect().top + y - sc.clientHeight / 2;
        else window.scrollBy(0, br.top + y - window.innerHeight / 2);
        readView();
        await tick();
      },
      rowElement: (i) => {
        const r = layout.rowAtIdx(i);
        return r ? (bodyEl?.querySelector(`[data-rk="${CSS.escape(r.key)}"]`) ?? null) : null;
      },
    }),
  );

  /** A file the user asked to jump to while a search filter hid it (Codex #38). */
  let hiddenJumpPath = $state<string | null>(null);
  let pendingLineJump: { d: DiffResp; path: string; line: number; side?: 'old' | 'new' | null } | null = null;
  $effect(() => {
    if (!search) hiddenJumpPath = null;
  });
  $effect(() => {
    const pj = pendingLineJump;
    if (!pj || pj.d !== diff) return;
    if (vs.loaded.has(pj.path)) {
      pendingLineJump = null;
      void scrollToFile(pj.path, pj.line, pj.side);
    } else if (vs.errors.has(pj.path)) {
      pendingLineJump = null;
    }
  });

  async function clearSearchAndReveal(path: string): Promise<void> {
    rawSearch = '';
    search = '';
    hiddenJumpPath = null;
    await tick();
    await scrollToFile(path);
  }

  /** Jump to a file (and optional line/side): expand it, wait for lazy hunks
   *  if jumping to a line, then scroll to the matching row. */
  async function scrollToFile(path: string, line?: number | null, side?: 'old' | 'new' | null): Promise<void> {
    const f = diff.files.find((x) => x.path === path);
    if (prMode && f) reading = path;
    if (f && isCollapsed(f)) patchVs({ overrides: { ...vs.overrides, [path]: false } });
    await tick();
    const bIdx = layout.blockIndexByPath.get(path);
    if (bIdx === undefined) {
      if (f && search) hiddenJumpPath = path;
      return;
    }
    hiddenJumpPath = null;
    const eff = vs.loaded.get(path) ?? f;
    if (line != null && eff && needsHunks(eff) && loadFile) {
      pendingLineJump = { d: diff, path, line, side };
    } else {
      pendingLineJump = null;
    }
    const idx = line != null ? layout.findLineRow(path, line, side) : layout.blockRowOffsets[bIdx];
    const targetRow = layout.rowAtIdx(idx);
    const b = bodyEl;
    if (!b || !targetRow) return;
    const isLineHit = line != null && targetRow.kind !== 'file';
    const y = layout.offsetAt(idx);
    const sc = activeScroller();
    const br = b.getBoundingClientRect();
    if (sc) sc.scrollTop += br.top - sc.getBoundingClientRect().top + y - (isLineHit ? 72 : 0);
    else window.scrollBy(0, br.top + y - (isLineHit ? 72 : 0));
    readView();
    await tick();
    requestAnimationFrame(() => {
      const el = rootEl?.querySelector(`[data-rk="${CSS.escape(targetRow.key)}"]`);
      el?.scrollIntoView({ block: isLineHit ? 'center' : 'start' });
    });
  }

  function toggleViewed(path: string): void {
    const next = new Set(viewed);
    const nowViewed = !next.has(path);
    if (nowViewed) next.add(path);
    else next.delete(path);
    viewedRaw = { for: diff, key: stateKey, v: next };
    // GitHub-style: ticking "Viewed" folds the file away; unticking reopens it.
    if (prMode) patchVs({ overrides: { ...vs.overrides, [path]: nowViewed } });
    if (prMode && viewedStorageKey) saveViewed(viewedStorageKey, diff.files, next, diff.whitespace_ignored === true ? undefined : vs.loaded);
  }

  function setAllViewed(mark: boolean, scope: readonly FileDiff[] = visibleFiles): void {
    // UX #49: merge visibleFiles into the existing viewed set so hidden files
    // (e.g., already-viewed tests when Hide tests is on) are never lost.
    const next = new Set(viewed);
    for (const f of scope) { if (mark) next.add(f.path); else next.delete(f.path); }
    viewedRaw = { for: diff, key: stateKey, v: next };
    if (prMode) patchVs({ overrides: { ...vs.overrides, ...Object.fromEntries(scope.map((f) => [f.path, mark])) } });
    if (prMode && viewedStorageKey) saveViewed(viewedStorageKey, diff.files, next, diff.whitespace_ignored === true ? undefined : vs.loaded);
  }

  const currentPath = $derived(layout.rowAtIdx(layout.rowAt(view.top + 1))?.file.path ?? null);
  publishPrFiles(() => (prMode && viewedStorageKey ? { key: prFeedKey(viewedStorageKey), headSha: diffHead || null, files: filteredFiles, unfilteredCount: diff.files.length, viewed, commentCounts, current: currentPath, jump: scrollToFile, toggleViewed, setAllViewed } : null));

  // ── Neighbour prefetch + search loading (diff-prefetch.ts), PR mode ──────
  // Warms the files around the one being read; a search loads the files it
  // can't search yet, up to SEARCH_CAP until "Load the rest" (searchAllFor).
  const unsearched = (p: string): boolean => { const f = byPath.get(p); return !!f && prefetchable(f) && !vs.loaded.has(p) && !vs.errors.has(p); };
  const prefetch = new PrefetchScheduler({
    run: (p, signal) => { const f = byPath.get(p); const lf = loadFile; const d = diff; return f && lf ? lf(f, { full: false, signal }).then((fd) => { if (!signal.aborted && d === diff) land(d, p, fd ?? { ...f, hunks: [], hunks_omitted: true, too_large: false }, null); }, () => {}) : Promise.resolve(); },
    wanted: (p) => unsearched(p) && !inflight.has(p) && !(landed?.d === diff && landed.loaded.has(p)),
    busy: () => inflight.size,
    full: prDiffCacheNearCap,
  });
  const fileOrder = $derived(visibleFiles.map((f) => f.path));
  let searchAllFor = $state('');
  let lastSearchPlanned: { d: DiffResp; q: string; all: boolean } | null = null;
  $effect(() => {
    const at = currentPath, q = search, all = searchAllFor === search, d = diff;
    if (!prMode || !loadFile || d.files.length === 0) return;
    if (!shouldAutoPrefetchNeighbors({ prMode, fileCount: d.files.length, truncated: d.truncated, reader, search: q }) && !(q && all)) { untrack(() => prefetch.reset()); return; }
    if (q && lastSearchPlanned && lastSearchPlanned.d === d && lastSearchPlanned.q === q && lastSearchPlanned.all === all) return;
    lastSearchPlanned = q ? { d, q, all } : null;
    untrack(() => prefetch.planSoon(() => (q ? searchPlan(fileOrder, Math.max(0, fileOrder.indexOf(at ?? '')), unsearched, all ? Infinity : SEARCH_CAP).paths : neighbours(fileOrder, Math.max(0, fileOrder.indexOf(at ?? ''))))));
  });
  const searchLeft = $derived(search && prMode && loadFile ? searchPlan(fileOrder, 0, unsearched, 0).total : 0);
  /** This search began with more unloaded files than it loads by itself (counted once per term). */
  const searchCapped = $derived(!!search && untrack(() => searchLeft) > SEARCH_CAP);

  const viewedCount = $derived(filteredFiles.reduce((n, f) => n + (viewed.has(f.path) ? 1 : 0), 0));
  const totalFiles = $derived(visibleFiles.length);
  const lazyCount = $derived(diff.files.reduce((n, f) => n + (f.hunks_omitted ? 1 : 0), 0));

  let navFocusIdx = $state(-1);
  async function scrollToRowIndex(idx: number): Promise<void> {
    const b = bodyEl;
    if (idx < 0 || idx >= layout.n || !b) return;
    const sc = activeScroller();
    const br = b.getBoundingClientRect();
    const y = layout.offsetAt(idx);
    if (sc) sc.scrollTop += br.top - sc.getBoundingClientRect().top + y - 24;
    else window.scrollBy(0, br.top + y - 24);
    readView();
    await tick();
  }
  function navToFile(delta: number): void {
    const files = filteredFiles;
    if (files.length === 0) return;
    const curIdx = currentPath ? files.findIndex((f) => f.path === currentPath) : -1;
    navFocusIdx = Math.max(0, Math.min(files.length - 1, (curIdx >= 0 ? curIdx : navFocusIdx) + delta));
    void scrollToFile(files[navFocusIdx].path);
  }
  /** ⌥S: stage (Staged view: unstage) the hunk being read; the scroll stays, so the next hunk moves up. */
  function stageHunkAtTop(e: KeyboardEvent): void {
    const h = wip && !wsNoStage && !applying && !(e.target as HTMLElement).closest('input, textarea') ? hunkRowNear(layout, layout.rowAt(view.top + 16)) : null;
    if (h) { e.preventDefault(); void applyHunk(h.eff, h.hi, h.hunk, wip!.target === 'staged' ? 'unstage' : 'stage'); }
  }
  function onDiffKeydown(e: KeyboardEvent): void {
    const d = fileNavDelta(e);
    if (d !== 0) { e.preventDefault(); navToFile(d); return; }
    if (e.metaKey || e.ctrlKey || e.altKey) { if (e.altKey && e.code === 'KeyS') stageHunkAtTop(e); return; }
    const cur = () => layout.rowAt(view.top + 16);
    dispatchDiffKeydown(e, {
      prMode, isMobile, canIgnoreWs, currentPath,
      navFile: navToFile,
      navHunk: (delta) => void scrollToRowIndex(layout.findNextHunk(cur(), delta)),
      navComment: () => void scrollToRowIndex(layout.findNextUnresolvedComment(cur())),
      toggleSplit: () => { mode = mode === 'split' ? 'unified' : 'split'; },
      toggleWrap, toggleWs, toggleViewed,
    });
  }

  const langCache = new Map<string, string | null>();
  function langOf(path: string): string | null {
    if (hlGen < 0 || !hlReady) return null;
    let l = langCache.get(path);
    if (l === undefined) {
      l = langFromPath(path);
      langCache.set(path, l);
    }
    return l;
  }
  const sign = (l: DiffLine) => (l.origin === 'add' ? '+' : l.origin === 'del' ? '−' : '');
</script>

<div
  class="diff-root"
  class:pr={prMode}
  class:nowrap={!wrapLines}
  bind:this={rootEl}
  {@attach (el) => { el.addEventListener('keydown', onDiffKeydown); return () => el.removeEventListener('keydown', onDiffKeydown); }}
  role="region"
  aria-label="Diff viewer"
  tabindex="-1"
>
  <!-- A line-number gutter. When it can act (comment on the line / select it for
       staging) it is a real <button> with a spoken label; of a row's two gutters
       only one is a tab stop (the other stays mouse-clickable) so a diff does not
       double its tab order. A cell with no number is a plain, inert box. -->
  {#snippet gut(side: 'old' | 'new', n: number | null, other: number | null, act: ((e: MouseEvent) => void) | null, kind: 'comment' | 'select', pressed?: boolean)}
    {#if act && n != null}
      <button
        type="button"
        data-find-skip
        class="gut {side}"
        class:commentable={kind === 'comment'}
        class:selectable={kind === 'select'}
        tabindex={side === 'new' || other == null ? 0 : -1}
        aria-label="{kind === 'comment' ? 'Comment on' : 'Select'} line {n}"
        aria-pressed={kind === 'select' ? pressed === true : undefined}
        onclick={act}
      >{n}</button>
    {:else}
      <span data-find-skip class="gut {side}">{n ?? ''}</span>
    {/if}
  {/snippet}

  {#snippet composerBox()}
    <div class="composer">
      <textarea dir="auto" aria-label="Line comment" class="input" rows="2" bind:value={composerText} onfocus={revealComposer} use:focusFirstField
        onkeydown={(e) => onComposerKeydown(e, composerBusy, () => patchVs({ composer: null }), () => void submitComment())}
        placeholder="Comment on {vs.composer?.side === 'old' ? 'old ' : ''}line {vs.composer?.line}… (⌘↵ to post, Esc to close)"></textarea>
      <div class="composer-actions">
        <span class="composer-hint dim">{prCommentPostHint(commentActions?.postTarget?.(), 'post')}</span>
        <button class="btn small" onclick={() => patchVs({ composer: null })}>Cancel</button>
        <button class="btn small primary" disabled={composerBusy || composerText.trim() === ''} title="Post comment (⌘↵)" onclick={submitComment}>
          {composerBusy ? 'Posting…' : 'Comment'}
        </button>
      </div>
    </div>
  {/snippet}

  <!-- One row of the flattened diff. Every row root carries `use:measure`. -->
  <!-- No whitespace around the {#if}: it would render inside the code cell. -->
  {#snippet codeText(content: string, lang: string | null, key: string, words: WordRange[] | null = null)}{@const scope = key.split(':')[0]}{#if content.length > LINE_CUT && !expandedLines.has(key)}{@html hl.html(content.slice(0, LINE_CUT), lang, scope)}<button
        type="button"
        class="line-cut-btn"
        data-find-skip
        aria-label={`Expand line (${kb(content.length)})`}
        title={`Show the full line (${kb(content.length)})`}
        onclick={(e) => { expandedLines.add(key); void refocusRow(e.currentTarget, rootEl); }}>… expand line ({kb(content.length)})</button
      >{:else}{@html markWords(hl.html(content, lang, scope), words)}{/if}{/snippet}

  {#snippet aiCards(items: readonly AiOverlayItem[])}
    <div class="ai-overlay-slot" data-find-skip>
      {#each items as item (item.key)}<DiffAiFindingCard {item} onEditComment={aiOverlay?.onEditComment} onPostComment={aiOverlay?.onPostComment} onDismissItem={aiOverlay?.onDismissItem} onFixItem={aiOverlay?.onFixItem} />{/each}
    </div>
  {/snippet}

  {#snippet rowView(r: Row, i: number)}
    {#if r.kind === 'file'}
      {@const stats = fileStat(r.file)}
      {@const cCount = commentCounts.get(r.file.path) ?? 0}
      {@const aiFileCount = showAiOverlay && aiIdx ? aiOverlayCountForFile(aiIdx, r.file.path) : 0}
      {@const isViewed = prMode && viewed.has(r.file.path)}
      {@const st = prMode ? fileStatus(r.file) : null}
      {@const splitAt = r.file.path.lastIndexOf('/') + 1}
      <div
        class="drow drow-file"
        class:first={r.first}
        class:open={!r.collapsed}
        class:viewed={isViewed}
        id="dfile-{r.file.path}"
        data-rk={r.key}
        use:measure={[r.key, i]}
      >
        <!-- Row, not a single button: the ⋯ menu can't nest inside the collapse
             button (nested <button> is invalid HTML and swallows the click). -->
        <div class="dfile-headrow">
          <button class="dfile-head" aria-expanded={!r.collapsed} onclick={() => toggleCollapsed(r.file)}>
            <span class="dfile-chevron">
              <Icon name={r.collapsed ? 'chevronRight' : 'chevronDown'} size={12} />
            </span>
            {#if st}
              <span class="fstat fstat-{st.kind}" data-find-skip role="img" aria-label={st.label} title={st.label}>{st.glyph}</span>
            {/if}
            <span class="dfile-path mono" dir="ltr" title={r.file.path}>
              <span class="dfile-parent">{#if r.file.old_path}{r.file.old_path}<span class="rename-arrow"> → </span>{/if}{r.file.path.slice(0, splitAt)}</span><span class="dfile-name">{r.file.path.slice(splitAt)}</span>
            </span>
            <span class="grow"></span>
            {#if prMode && aiFileCount > 0}
              <span class="file-comment-badge" data-find-skip title="{plural(aiFileCount, 'AI finding')}"><Icon name="sparkle" size={12} /> {aiFileCount}</span>
            {/if}
            {#if prMode && cCount > 0}
              <span class="file-comment-badge" data-find-skip title="{plural(cCount, 'comment')}">
                <Icon name="comment" size={12} /> {cCount}
              </span>
            {/if}
            <span class="add" data-find-skip>+{stats.add}</span>
            <span class="del" data-find-skip>−{stats.del}</span>
          </button>
          {#if prMode}
            <!-- Sibling of the collapse button, never nested inside it. -->
            <label class="dfile-viewed" data-find-skip title={isViewed ? 'Viewed — untick to reopen' : 'Mark as viewed (folds the file away)'}>
              <input
                type="checkbox"
                checked={isViewed}
                onchange={() => toggleViewed(r.file.path)}
                aria-label="Mark {r.file.path} as viewed"
              />
              <span>Viewed</span>
            </label>
          {/if}
          <DiffFileActions {repoId} file={r.file} onmenu={(e, route) => fileToolsMenu(e, r.file, route)} />
        </div>
      </div>
    {:else if r.kind === 'hunk'}
      <div class="drow inf hunk-header mono" dir="ltr" data-rk={r.key} use:measure={[r.key, i]}>
        <span>{r.hunk.header}</span>
        {#if wip && repoId}
          {@const w = wip}
          <span class="grow"></span>
          <button
            class="hunk-btn"
            disabled={applying || wsNoStage} title={wsNoStage ? 'Show whitespace changes to stage parts of a file' : undefined}
            onclick={() => void applyHunk(r.eff, r.hi, r.hunk, w.target === 'staged' ? 'unstage' : 'stage')}
          >{selLabel(w.target === 'staged' ? 'Unstage' : 'Stage', r.file.path, r.hi)}</button>
          {#if w.target === 'worktree'}
            <button
              class="hunk-btn danger"
              disabled={applying || wsNoStage} title={wsNoStage ? 'Show whitespace changes to discard parts of a file' : undefined}
              onclick={() => void applyHunk(r.eff, r.hi, r.hunk, 'discard')}
            >{selLabel('Discard', r.file.path, r.hi)}</button>
          {/if}
        {/if}
      </div>
    {:else if r.kind === 'line'}
      {@const lang = langOf(r.file.path)}
      {@const pick = !!wip && !wsNoStage && r.line.origin !== 'context'}
      {@const act = wip ? (pick ? (e: MouseEvent) => selectLine(e, r.file.path, r.hi, r.li, r.line, (vs.loaded.get(r.file.path) ?? r.file).hunks[r.hi]?.lines) : null) : prMode && onAddComment ? () => gutterClick(r.file.path, r.line) : null}
      {@const picked = pick ? isSelected(r.file.path, r.hi, r.li) : undefined}
      <div
        class="vrow dline {r.line.origin}"
        class:selected={picked === true}
        data-rk={r.key}
        use:measure={[r.key, i]}
      >
        {@render gut('old', r.line.old_line, r.line.new_line, act, wip ? 'select' : 'comment', picked)}
        {@render gut('new', r.line.new_line, r.line.old_line, act, wip ? 'select' : 'comment', picked)}
        <span class="sign" data-find-skip>{sign(r.line)}</span>
        <span class="code mono">{@render codeText(r.line.content, lang, r.key, lineWords(vs.loaded.get(r.file.path) ?? r.file, r.hi, r.line))}</span>
      </div>
    {:else if r.kind === 'split'}
      {@const lang = langOf(r.file.path)}
      {@const L = r.sr.left}
      {@const R = r.sr.right}
      <div class="vrow split-vrow" data-rk={r.key} use:measure={[r.key, i]}>
        {@render gut('old', L?.old_line ?? null, null, prMode && onAddComment && L ? () => gutterClick(r.file.path, L) : null, 'comment')}
        <span class="code mono half {L ? (L.origin === 'del' ? 'del' : '') : 'void'}"
          >{#if L}{@render codeText(L.content, lang, r.key + ':L', lineWords(vs.loaded.get(r.file.path) ?? r.file, r.hi, L))}{/if}</span>
        {@render gut('new', R?.new_line ?? null, null, prMode && onAddComment && R ? () => gutterClick(r.file.path, R) : null, 'comment')}
        <span class="code mono half {R ? (R.origin === 'add' ? 'add' : '') : 'void'}"
          >{#if R}{@render codeText(R.content, lang, r.key + ':R', lineWords(vs.loaded.get(r.file.path) ?? r.file, r.hi, R))}{/if}</span>
      </div>
    {:else if r.kind === 'ai' || r.kind === 'fai'}
      <div class="ai-overlay-row" data-rk={r.key} data-ai-line={r.kind === 'ai' ? r.line : undefined} data-ai-side={r.kind === 'ai' ? r.side : undefined} use:measure={[r.key, i, true]}>
        {@render aiCards(r.items as readonly AiOverlayItem[])}
      </div>
    {:else if r.kind === 'comment'}
      <div class="comment-row" data-rk={r.key} use:measure={[r.key, i, true]}>
        {#each r.comments as c (c.id)}
          <CommentThread comment={c} onreply={onReplyComment} onresolve={onResolveComment} />
        {/each}
      </div>
    {:else if r.kind === 'composer'}
      <div class="comment-row" data-rk={r.key} use:measure={[r.key, i, true]}>
        {@render composerBox()}
      </div>
    {:else if r.kind === 'fcomments'}
      <!-- File-level comments (no line anchor, or line not in diff) -->
      <div class="file-comments-block" data-rk={r.key} use:measure={[r.key, i, true]}>
        <div class="file-comments-label dim">File comments</div>
        {#each r.comments as c (c.id)}
          {#if c.outdated || r.notShown?.has(c)}
            <span class="chip outdated-chip" title={c.outdated ? 'The code this comment was on has changed since' : 'This line is not in the diff shown (outside the changed context, or moved by a push)'}>
              {c.outdated ? 'Outdated' : 'Line not shown'}{c.line !== null ? ` · ${c.side === 'old' ? 'old ' : ''}line ${c.line}` : ''}
            </span>
          {/if}
          <CommentThread comment={c} onreply={onReplyComment} onresolve={onResolveComment} />
        {/each}
      </div>
    {:else if r.kind === 'more'}
      <div class="hunk-cap-cell" data-rk={r.key} use:measure={[r.key, i]}>
        <button class="btn small ghost hunk-cap-btn" onclick={() => showMore(r.file, r.hi)}>
          Show {formatNumber(r.remaining)} more {r.remaining === 1 ? 'line' : 'lines'}
        </button>
      </div>
    {:else if r.kind === 'note'}
      <div class="drow inf dfile-binary dim" data-rk={r.key} use:measure={[r.key, i]}>{r.text}</div>
    {:else if r.kind === 'large'}
      <div class="drow inf dfile-large" data-rk={r.key} use:measure={[r.key, i]}>
        <Icon name="file" size={13} />
        <span>Large file — {formatNumber(r.lines)} changed lines</span>
        {#if r.canLoad}
          <span aria-hidden="true">·</span>
          <button class="btn small" onclick={() => loadAnyway(r.file)}>Load anyway</button>
        {/if}
      </div>
    {:else if r.kind === 'pending'}
      <div class="drow inf dfile-pending" data-rk={r.key} use:measure={[r.key, i]}>
        <Skeleton rows={1} height={14} label="this file’s diff" grace={false} />
      </div>
    {:else if r.kind === 'error'}
      <div class="drow inf dfile-error" data-rk={r.key} use:measure={[r.key, i]}><LoadState variant="compact" what="this file’s diff" error={r.message} empty onretry={() => retryLoad(r.file)} /></div>
    {:else if r.kind === 'end'}
      <div class="drow drow-end" data-rk={r.key} use:measure={[r.key, i]}></div>
    {/if}
  {/snippet}

  <!-- Diff main area -->
  <div class="diff">
    {#if prMode}
      {@const DiffPrToolbar = DiffPrToolbarLazy.component}{#if DiffPrToolbar}<DiffPrToolbar
        lead={toolbarLead} unfilteredCount={diff.files.length}
        {reader} unresolved={reader ? comments.filter((c) => c.path === reader && !c.resolved).length : 0}
        onreturn={(path, close) => { if (close) reading = null; void clearSearchAndReveal(path); }}
        {totalFiles}
        {matchCount}
        searching={!!search}
        {viewedCount}
        {hideTests}
        {hiddenTests}
        add={totals.add}
        del={totals.del}
        largeNote={!!diff.truncated || (lazyCount > 0 && !loadFile)}
        bind:rawSearch
        {isMobile}
        bind:mode
        {wrapLines}
        canFold={visibleFiles.length > 1}
        {allCollapsed}
        ontogglewrap={toggleWrap}
        ontoggletests={toggleHideTests}
        onfold={() => setAllCollapsed(!allCollapsed)}
        feedKey={viewedStorageKey ? prFeedKey(viewedStorageKey) : null}
        canWs={canIgnoreWs} {ignoreWs} wsUnsupported={ignoreWs && diff.whitespace_ignored === false} ontogglews={toggleWs}
        searchDone={searchLeft > 0 ? totalFiles - searchLeft : null} searchOf={totalFiles}
        onsearchall={searchCapped && searchLeft > 0 && searchAllFor !== search ? () => (searchAllFor = search) : undefined}
        {aiCount} aiOpen={showAiOverlay} ontoggleai={() => (showAiOverlay = !showAiOverlay)}
      />{:else}<div class="diff-toolbar" aria-hidden="true"></div>{/if}
    {:else}
    <div class="diff-toolbar">
      <span class="diff-stats">
        {#if search}
          <span>{matchCount} / {plural(diff.files.length, 'file')}</span>
        {:else if diff.files.length !== 1}
          {plural(diff.files.length, 'file')}
        {/if}
        <!-- One file: its own header already names it with its counts. -->
        {#if diff.files.length !== 1}<span class="add">+{totals.add}</span> <span class="del">−{totals.del}</span>{/if}
        {#if diff.truncated || (lazyCount > 0 && !loadFile)}
          <span class="diff-note" title="The diff is too large to send at once; open a file to load its lines.">
            Large diff — some files load on demand
          </span>
        {/if}
      </span>
      <span class="grow"></span>
      <div class="toolbar-search-wrap">
          <input dir="auto" class="toolbar-search input" class:has-match-count={!!search} type="text" placeholder={diff.files.length === 1 ? 'Find in diff' : 'Search files & diff…'} bind:value={rawSearch} aria-label="Search files and diff content"
            onkeydown={(e) => { if (e.key === 'Escape' && rawSearch) { e.preventDefault(); rawSearch = ''; search = ''; } }} />
          {#if search}<span class="toolbar-match-count">{matchCount} match{matchCount === 1 ? '' : 'es'}</span>{/if}
          {#if rawSearch}<button type="button" class="toolbar-search-clear" aria-label="Clear search" title="Clear search" onclick={() => { rawSearch = ''; search = ''; }}><Icon name="x" size={12} /></button>{/if}
        </div>
      {#if diff.files.length > 1}<button class="btn small ghost" onclick={() => setAllCollapsed(!allCollapsed)} title={allCollapsed ? 'Expand every file (only the rows on screen render)' : 'Collapse every file'}>{allCollapsed ? 'Expand all' : 'Collapse all'}</button>{/if}
      {#if !isMobile}
        <div class="segmented" role="group" aria-label="Diff layout">
          <button class:active={mode === 'unified'} aria-pressed={mode === 'unified'} onclick={() => (mode = 'unified')}>Unified</button>
          <button class:active={mode === 'split'} aria-pressed={mode === 'split'} onclick={() => (mode = 'split')}>Side by side</button>
        </div>
        <button class="icon-btn" aria-pressed={wrapLines} aria-label="Wrap long lines" title={wrapLines ? 'Long lines wrap (w) — click to scroll them sideways instead' : 'Long lines scroll sideways (w) — click to wrap them'} onclick={toggleWrap}><Icon name="wrap" size={14} /></button>
      {/if}
      {#if canIgnoreWs}<button class="icon-btn" aria-pressed={ignoreWs} aria-label="Hide whitespace changes" title={ignoreWs ? 'Whitespace-only changes hidden, hunk staging off (i) — click to show them' : 'Hide whitespace-only changes (i)'} onclick={toggleWs}><Icon name="format" size={14} /></button>{/if}
      {@render toolbarLead?.()}
    </div>

    {/if}

    {#if prMode && reanchoredNotes.length > 0}
      <PrDraftNotesBanner items={reanchoredNotes} onconfirm={(n, c) => confirmNoteAnchor(n, c, false)} onopen={(n, c) => confirmNoteAnchor(n, c, true)} onjump={(p, l, s) => void scrollToFile(p, l, s)} ondiscard={(n) => { purgeFallbackDraftsForNote(composerDrafts, stateKey, n); setUnpublishedNotes(removeUnpublishedNote(unpublishedNotes, n.id)); if (vs.composer && (!n.head_sha || sameHeadSha(n.head_sha, diffHead)) && noteMatchesCoordinates(n, vs.composer.path, toNoteSide(vs.composer.side), vs.composer.oldLine, vs.composer.newLine)) composerText = ''; }} />
    {/if}
    {#if prMode && omissionLedger}
      <PrOmittedFilesBanner ledger={omissionLedger} {revisionMismatch} onselectpath={(p) => void scrollToFile(p)} onreload={onReloadDiff} ondismissmismatch={() => (revisionMismatch = null)} />
    {/if}

    {#if hiddenJumpPath && search}
      <div class="diff-hidden-jump" role="note">
        <span><code class="mono">{hiddenJumpPath}</code> is hidden by the active search “{search}”.</span>
        <button type="button" class="btn small ghost" onclick={() => void clearSearchAndReveal(hiddenJumpPath!)}>
          Clear search and reveal file
        </button>
      </div>
    {/if}

    {#if filteredFiles.length === 0}
      <div class="dim diff-empty">
        {#if search}
          <span>No files match your search.</span>
          <button type="button" class="btn small ghost" onclick={() => { rawSearch = ''; search = ''; hiddenJumpPath = null; }}>
            Clear search
          </button>
        {:else if commentedOnly}
          No files with comments match these filters.
        {:else if hiddenTests > 0}
          Only test files changed — they’re hidden.
        {:else}
          No changes.
        {/if}
      </div>
    {:else}
      <div class="diff-body" bind:this={bodyEl} style="padding-block: {pads.top}px {pads.bottom}px" {@attach (el) => { el.addEventListener('click', onBodyTap); return () => el.removeEventListener('click', onBodyTap); }}>
        {#each segs as seg (seg.key)}
          {#if seg.group}
            <div class="dtable" class:split={seg.split} dir="ltr">
              {#each seg.items as it (it.r.key)}
                {#if isOverlay(it.r)}<div class="drow-spacer" style="height: {spacerH(it.i)}px"></div>{:else}{@render rowView(it.r, it.i)}{/if}
              {/each}
            </div>
          {:else if isOverlay(seg.items[0].r)}
            <div class="drow-spacer" style="height: {spacerH(seg.items[0].i)}px"></div>
          {:else}
            {@render rowView(seg.items[0].r, seg.items[0].i)}
          {/if}
        {/each}
        {#each overlays as o (o.r.key)}
          <div class="drow-overlay" style="top: {o.top}px">{@render rowView(o.r, o.i)}</div>
        {/each}
      </div>
    {/if}
  </div>
</div>

<style>
  .diff-root { display: flex; flex-direction: column; min-height: 0; }
  .toolbar-search-wrap { position: relative; display: flex; align-items: center; }
  .toolbar-search { font-size: var(--fs-xs); height: 26px; padding-block: 0; padding-inline: 8px 28px; width: 180px; }
  .toolbar-search.has-match-count { padding-inline-end: 96px; }
  .diff-hidden-jump { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 6px 10px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); font-size: var(--fs-xs); color: var(--text-dim); }
  .toolbar-match-count { position: absolute; inset-inline-end: 24px; font-size: var(--fs-xs); color: var(--text-dim); pointer-events: none; white-space: nowrap; }
  .toolbar-search-clear { position: absolute; inset-inline-end: 4px; display: inline-flex; align-items: center; justify-content: center; width: 18px; height: 18px; border: none; border-radius: var(--radius-s); background: transparent; color: var(--text-dim); cursor: pointer; padding: 0; }
  .toolbar-search-clear:hover { background: var(--hover); color: var(--text); }
  .diff { display: flex; flex-direction: column; gap: 10px; flex: 1; min-width: 0; }
  .diff-toolbar { display: flex; align-items: center; gap: 10px; }
  .diff-stats { font-size: var(--fs-s); color: var(--text-dim); display: inline-flex; gap: 8px; align-items: center; }
  /* The +/− stats only — a diff row also carries `.add` / `.del`, and these
     made added code green and bold over its syntax colours. */
  :is(.diff-stats, .dfile-head) .add {
    color: var(--success);
    font-weight: 600;
    font-size: var(--fs-xs);
  }
  :is(.diff-stats, .dfile-head) .del {
    color: var(--danger);
    font-weight: 600;
    font-size: var(--fs-xs);
  }
  .diff-empty {
    padding: 24px;
    text-align: center;
  }
  .diff-note {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  /* ── Windowed body. Each file still reads as one bordered card, drawn by
     its rows: the header row owns the top edge, in-file rows the side edges
     and the end row the bottom edge. */
  .diff-body {
    position: relative;
    min-width: 0;
  }
  .drow-file { padding-top: 10px; }
  .drow-file.first { padding-top: 0; }
  .inf, .dtable { border-inline: 1px solid var(--border); background: var(--surface); }
  .drow-end { height: 4px; border: 1px solid var(--border); border-top: none; border-end-start-radius: var(--radius-m); border-end-end-radius: var(--radius-m); background: var(--surface); }
  .drow-overlay { position: absolute; inset-inline: 0; top: 0; z-index: 2; }
  .ai-overlay-row { border-inline: 1px solid var(--border); background: var(--bg); }
  .dfile-large, .dfile-error { display: flex; align-items: center; gap: 8px; padding: 12px 14px; font-size: var(--fs-s); }
  .dfile-large { color: var(--text-dim); }
  .dfile-error { color: var(--danger); }
  .dfile-pending { padding: 12px 14px; font-size: var(--fs-s); }
  .dfile-head {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    padding: 6px 12px;
    border: none;
    background: var(--surface-2);
    cursor: pointer;
    font-size: var(--fs-s);
    color: var(--text);
    text-align: start;
  }
  .dfile-path {
    font-size: var(--fs-xs);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* Drop the parent first so paths with a common prefix stay distinct. */
  .dfile-path { display: flex; min-width: 0; }
  .dfile-parent, .dfile-name { overflow: hidden; text-overflow: ellipsis; }
  .dfile-parent { color: var(--text-dim); }
  .dfile-name { flex-shrink: 0; max-inline-size: 100%; }
  @media (max-width: 1024px) {
    .dfile-headrow .dfile-head { gap: 6px; padding-inline: 8px; min-height: 44px; }
    .dfile-headrow .dfile-path { display: block; flex: 1; font-size: var(--fs-s); }
    .dfile-parent { display: block; font-size: var(--fs-xs); }
    .dfile-name { white-space: normal; overflow-wrap: anywhere; text-wrap: balance; }
    .dfile-viewed { justify-content: center; min-inline-size: 44px; }
    .dfile-viewed span { display: none; }
    .dfile-head .grow { display: none; }
  }
  /* Direction-aware glyphs: the sidebar-collapse and file-collapse chevrons
     mirror under RTL via Icon's DIRECTIONAL set; the literal "→" of a
     "from → to" rename is text, so it is mirrored here. */
  .dfile-chevron,
  .rename-arrow {
    display: inline-flex;
  }
  :global([dir='rtl']) .rename-arrow {
    transform: scaleX(-1);
  }
  .dfile-binary {
    padding: 14px;
    font-size: var(--fs-s);
  }
  .file-comment-badge { display: inline-flex; align-items: center; gap: 2px; font-size: var(--fs-xs); color: var(--accent-text); white-space: nowrap; flex-shrink: 0; }

  .outdated-chip {
    display: inline-block;
    margin-block-end: 4px;
    font-size: var(--fs-xs);
    color: var(--warning);
    background: var(--warning-soft);
  }
  /* File-level unanchored comments */
  .file-comments-block {
    border-inline: 1px solid var(--border);
    padding: 8px 14px 10px;
    background: color-mix(in srgb, var(--accent) 5%, var(--bg));
    border-bottom: 1px solid var(--border);
  }
  .file-comments-label {
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: 0.06em;
    margin-bottom: 4px;
  }

  .dfile-headrow {
    display: flex;
    align-items: stretch;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
  }
  .drow-file.open .dfile-headrow {
    border-end-start-radius: 0;
    border-end-end-radius: 0;
  }
  .dfile-headrow .dfile-head {
    min-width: 0;
  }
  .hunk-header {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 2px 12px;
    font-size: var(--fs-xs);
    color: var(--accent-text);
    background: color-mix(in srgb, var(--accent) 7%, var(--surface));
    border-top: 1px solid var(--border);
    border-bottom: 1px solid var(--border);
  }
  .dtable {
    font-size: var(--fs-xs);
    line-height: 1.55;
  }
  .gut {
    width: 42px;
    min-width: 42px;
    text-align: end;
    padding-block: 0; padding-inline: 4px 8px;
    color: var(--text-dim);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    user-select: none;
    vertical-align: top;
    border-inline-end: 1px solid var(--border);
  }
  /* The actionable gutters are real buttons: reset the UA button chrome. */
  button.gut {
    appearance: none;
    margin: 0;
    background: none;
    border-block: 0;
    border-inline-start: 0;
    line-height: inherit;
    border-radius: 0;
  }
  button.gut:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .gut.commentable,
  .gut.selectable {
    cursor: pointer;
  }
  .gut.commentable:hover,
  .gut.selectable:hover {
    background: var(--accent-soft-strong);
    color: var(--accent-text);
  }
  .hunk-btn {
    flex-shrink: 0;
    padding: 1px 6px;
    border: 1px solid var(--accent-line);
    border-radius: var(--radius-s);
    background: none;
    color: var(--accent-text);
    font-size: var(--fs-xs);
    cursor: pointer;
    white-space: nowrap;
  }
  .hunk-header > span:first-child { overflow-wrap: anywhere; min-inline-size: 0; }
  @media (pointer: coarse) {
    .hunk-header:has(.hunk-btn) { flex-wrap: wrap; }
    .hunk-btn { min-block-size: 44px; padding-inline: 10px; font-size: var(--fs-s); }
  }
  .hunk-btn:hover:not(:disabled) {
    background: var(--accent-soft);
  }
  .hunk-btn:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  .hunk-btn.danger {
    border-color: color-mix(in srgb, var(--danger) 40%, transparent);
    color: var(--danger);
  }
  .hunk-btn.danger:hover:not(:disabled) {
    background: color-mix(in srgb, var(--danger) 16%, transparent);
  }
  /* Line selection wins over the add/del row tints below it. */
  .vrow.dline.selected,
  .vrow.dline.selected .gut {
    background: var(--accent-soft);
  }
  .sign {
    width: 16px;
    text-align: center;
    color: var(--text-dim);
    user-select: none;
    font-family: var(--font-mono);
  }
  .code {
    padding-block: 0; padding-inline: 4px 10px;
    white-space: pre-wrap;
    word-break: break-all;
    user-select: text;
  }
  .comment-row { padding: 6px 12px; background: var(--bg); border: 1px solid var(--border); }
  .ai-overlay-slot { grid-column: 1 / -1; padding: 4px 12px; background: var(--bg); border-block: 1px solid var(--border); }
  .composer { display: flex; flex-direction: column; gap: 6px; max-width: 560px; }
  .composer-actions { display: flex; align-items: center; justify-content: flex-end; flex-wrap: wrap; gap: 6px; }
  .composer-hint { flex: 1 1 180px; min-width: 0; font-size: var(--fs-xs); }

  /* ── Mobile + tablet (≤1024px): readable diffs that fit the viewport width.
     Wrap long code lines (no horizontal page overflow), bump the tiny code +
     gutter + toolbar text up to a legible size, and let the file-navigator (PR
     mode) sit above the diff as a collapsible strip instead of a side rail.
     The breakpoint is 1024 so the tablet range (iPad portrait 834, real-phone
     landscape 932) gets the fits-the-width treatment — at those widths the
     240px nav rail + diff would otherwise clip the code off-screen right. */
  @media (max-width: 1024px) {
    .diff-body {
      max-width: 100%;
    }
    /* The diff is its own vertical scroll container on mobile (E2E invariant):
       hosts (PR/review/history) embed DiffViewer without always wrapping it in a
       scroll pane, so own it here. min-width:0 lets the flex child shrink so the
       wrapping .code below actually fits the viewport instead of pushing wider. */
    .diff {
      overflow-y: auto;
      -webkit-overflow-scrolling: touch;
      overscroll-behavior: contain;
      min-width: 0;
      max-width: 100%;
    }
    .diff-root {
      min-width: 0;
      max-width: 100%;
    }
    .diff-toolbar { flex-wrap: wrap; gap: 8px; }
    .toolbar-search-wrap { flex: 1; min-width: 120px; }
    .diff-stats { font-size: var(--fs-m); }
    :is(.diff-stats, .dfile-head) :is(.add, .del) { font-size: var(--fs-m); }
    .toolbar-search { font-size: var(--fs-m); height: 32px; width: 100%; }
    .dfile-head { font-size: var(--fs-m); padding: 8px 12px; min-height: 40px; }
    .dfile-path { font-size: var(--fs-m); }
    .hunk-header { font-size: var(--fs-s); padding: 4px 12px; }
    /* The fixed gutter+sign grid columns keep the code column from being
       stretched past the viewport by a single long token — it wraps within its
       remaining width (E2E seeds 140-char lines that must wrap, not clip). */
    .dtable { font-size: var(--fs-s); }
    .gut {
      font-size: var(--fs-xs);
      width: 30px;
      min-width: 30px;
      padding-block: 0; padding-inline: 2px 4px;
    }
    .sign { width: 13px; }
    /* Wrap code so long lines don't push the page wider than the screen.
       overflow-wrap:anywhere is the belt-and-suspenders for unbreakable tokens. */
    .code {
      font-size: var(--fs-s);
      white-space: pre-wrap;
      word-break: break-word;
      overflow-wrap: anywhere;
    }
    .composer { max-width: 100%; }
    /* Narrower mobile gutters; the code cell wraps. (Split-vrow is never
       reached on mobile — effMode forces unified.) */
    .dtable .vrow { grid-template-columns: 30px 30px 13px 1fr; }
    .vrow .code { white-space: pre-wrap; word-break: break-word; overflow-wrap: anywhere; }

    /* ── Touch targets (no hover on touch → affordances must be persistent). ── */
    /* "Show N more lines" hunk-cap button. */
    .hunk-cap-btn { font-size: var(--fs-s); min-height: 32px; padding: 6px 12px; }
    .composer-actions > button { min-block-size: var(--hit-min); padding: 6px 14px; }
    /* PR inline-comment affordance: widen the gutter tap zone and surface a
       persistent "+" hint (the desktop hover hint is invisible on touch). */
    /* No width of its own: the grid column (30 px) sizes it; a wider box
       overflowed the column. A thumb taps the line itself (onBodyTap). */
    .gut.commentable { position: relative; }
    .gut.commentable::after {
      content: '+';
      position: absolute;
      inset-inline-start: 2px;
      top: 1px;
      font-size: var(--fs-xs);
      line-height: 1;
      color: var(--accent-line-strong);
      pointer-events: none;
    }
  }

  .line-cut-btn { display: inline; margin-inline-start: 6px; padding: 0 6px; border: 1px solid var(--border); border-radius: var(--radius-s); background: transparent; color: var(--accent-text); font: inherit; font-size: var(--fs-xs); cursor: pointer; white-space: nowrap; }
  .line-cut-btn:hover { background: var(--accent-soft); }
  .line-cut-btn:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 1px; }
  .hunk-cap-cell { text-align: center; padding: 4px 8px; border-top: 1px dashed var(--border); }
  .hunk-cap-btn { font-size: var(--fs-xs); color: var(--text-dim); }
  .hunk-cap-btn:hover { color: var(--text); }
  .vrow { display: grid; grid-template-columns: 42px 42px 16px 1fr; align-items: start; }
  .dline { contain: layout style; }
  .vrow .gut { display: block; width: auto; min-width: 0; align-self: stretch; }
  .vrow.dline.add { background: color-mix(in srgb, var(--success) 11%, transparent); }
  .vrow.dline.del { background: color-mix(in srgb, var(--danger) 10%, transparent); }
  .split-vrow { grid-template-columns: 42px 1fr 42px 1fr; }
  .split-vrow .code.half.add { background: color-mix(in srgb, var(--success) 11%, transparent); }
  .split-vrow .code.half.del { background: color-mix(in srgb, var(--danger) 10%, transparent); }
  .split-vrow .code.half.void { background: color-mix(in srgb, var(--text-dim) 6%, transparent); }
  /* Word marks (diff-words.ts): a stronger tint of the row's colour; syntax colours stay. */
  .dline.add :global(.dw), .code.half.add :global(.dw) { background: color-mix(in srgb, var(--success) 32%, transparent); border-radius: 2px; }
  .dline.del :global(.dw), .code.half.del :global(.dw) { background: color-mix(in srgb, var(--danger) 30%, transparent); border-radius: 2px; }
</style>
