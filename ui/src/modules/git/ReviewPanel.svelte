<script lang="ts">
  import { registry } from '../../lib/commands.svelte';
  import { plural } from '../../lib/plural'; import { fmtLocalDateTime } from '../../lib/dateFmt';
  // AI review panel: start review agents, refresh via WS reviewBus (no poll),
  // approve/decline individual draft comments. Supports live per-agent progress
  // cards, a configure-agents modal, and a merge-readiness panel.
  import { onDestroy, untrack } from 'svelte';
  import { summaryFallback, summaryFallbackTitle } from './reviewFallback';
  import { toastError } from '../../lib/toastError';
  import { api, ApiError, isAbortError } from '../../lib/api/client';
  import { prDiffFile, prDiffSummary } from '../../lib/diff/diff-load';
  import { alreadyOnPr } from './reviewPost';
  import type {
    Review, ReviewComment,
    RepoReviewConfigResp, StartReviewReq, FileDiff, DiffLine, MergeReadiness, ReviewTriage, EditReviewCommentReq, PrDetail,
  } from '../../lib/api/types';
  import { postAllPlan, triageIndex, type PostAllPlan } from './reviewTriage';
  import { askDismissal, fetchTriage } from './reviewTriageApi';
  import ReviewConfigModal from './ReviewConfigModal.svelte';
  import PostCommentsConfirm from './PostCommentsConfirm.svelte';
  import ReviewCommentTriage from './ReviewCommentTriage.svelte';
  import ReviewMergeGate from './ReviewMergeGate.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import Modal from '../../lib/components/Modal.svelte';
  import AgentChip from '../../lib/components/AgentChip.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import JiraIssuePicker from '../agents/JiraIssuePicker.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { confirmOutward } from '../../lib/confirmOutward';
  import { confirmer } from '../../lib/confirm.svelte';
  import {
    buildApproveCommentPayload,
    executeBulkPostWithReconcile,
    type ApproveCommentResponseLike,
    type CommentAnchorOverridePayload,
  } from './reviewScopeHygiene';
  import ProviderIcon from '../../lib/components/ProviderIcon.svelte';
  import ReviewAgents from './ReviewAgents.svelte';
  import ReviewScope from './ReviewScope.svelte';
  import ReviewIncomplete from './ReviewIncomplete.svelte';
  import ReviewPollStale from './ReviewPollStale.svelte';
  import FixReviewButton from './FixReviewButton.svelte';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import { runStatus } from '../../lib/status';
  import FindingsBoard from './FindingsBoard.svelte';
  import { findingBus, reviewBus } from '../../lib/events.svelte';
  import { dedupeComments, dedupeReviews, resolveRepoOwnership, selectActivePrReview, upsertReviewInHistory } from './reviewRepoBinding';
  import { usePageActive } from '../../lib/pageActive.svelte'; import { watchPageActive } from '../../lib/pagePoll.svelte'; const isPageActive = usePageActive();
  import { appLive } from '../../lib/live';
  import { snippetLinesFor } from './reviewSnippetIndex';
  import { collectSnippetPaths, sameReviewPayload } from './reviewPanelHelpers';
  import { handleEditKeydown, repoReviewConfigBadge, shouldCollapseReviewInputs } from './gitUiHelpers';
  import { copyWithToast } from '../../lib/clipboard';
  import { prFilesBridge, prFilesKey } from './prFilesBridge.svelte';
  import { renderPrMarkdown } from './prMarkdown';
  import { createReviewCoverage } from './reviewPanel/coverage.svelte';
  import CoverageBar from './reviewPanel/CoverageBar.svelte';
  import ReviewInputs from './reviewPanel/ReviewInputs.svelte';
  import DiffSnippet from './reviewPanel/DiffSnippet.svelte';
  import AnchorNotice from './reviewPanel/AnchorNotice.svelte';

  interface Props {
    repoId: string;
    prNumber: number;
  }
  let { repoId, prNumber }: Props = $props();

  // Server payloads, replaced wholesale (never mutated): `$state.raw`.
  let review = $state.raw<Review | null>(null);
  // History: all past runs (newest first); review is always history[0] when set
  let history = $state.raw<Review[]>([]);
  let lastAdopted: Review | null = null;
  function adoptReview(r: Review): boolean {
    if (review !== null && review === lastAdopted && sameReviewPayload(lastAdopted, r)) return false;
    lastAdopted = r;
    review = r;
    history = upsertReviewInHistory(history, r);
    return true;
  }
  let loading = $state(true);
  /** A failed history load — shown inline with Retry instead of falling
   *  through to "No review yet" (which offered to start a duplicate run). */
  let loadError = $state<string | null>(null);
  let starting = $state(false);
  let cancelling = $state(false);
  // Reads started before a new run/cancel/retry must not restore old progress.
  let reviewGeneration = 0;
  let disposed = false;
  function cancelPendingPostConfirm(): void {
    if (!postConfirm) return;
    const pending = postConfirm;
    postConfirm = null;
    pending.done(null);
  }
  onDestroy(() => {
    disposed = true;
    reviewGeneration++;
    if (pollTimer !== null) {
      clearTimeout(pollTimer);
      pollTimer = null;
    }
    cancelPendingPostConfirm();
  });
  // Fallback poll (visibility-gated) used only while the review is running and
  // no WS event has arrived yet — keeps the panel alive if the WS drops.
  let pollTimer: ReturnType<typeof setTimeout> | null = null;
  let pollCount = $state(0);
  let pollPaused = $state(false);
  let pollStale = $state(false);
  // Merge-readiness data from the dedicated endpoint (fetched after a run completes).
  let mergeReadiness = $state.raw<MergeReadiness | null>(null);
  let mergeReadinessLoading = $state(false);
  let readinessError = $state<string | null>(null);
  let readinessRequest = 0;
  // Each comment's finding + copies already on the PR (the board loads its own findings).
  let triage = $state.raw<ReviewTriage | null>(null);
  const triageIx = $derived(triageIndex(triage, review?.id ?? null));
  const uniqueComments = $derived(dedupeComments(review?.comments ?? []));
  const pastHistory = $derived(review ? history.filter((r) => r.id !== review?.id) : history.slice(1));

  function pollDelay(count: number): number {
    // While the event socket is up, `review_changed` (reviewBus, below)
    // drives the refetches; this chain is only a 30 s safety net then.
    if (appLive.connected()) return 30_000;
    if (count < 5) return 2000;
    if (count < 15) return 5000;
    return 10000;
  }
  let historyExpanded: Record<number, boolean> = $state.raw({});
  // A child <ReviewAgents> retried one agent: adopt the refreshed review and
  // resume polling so we keep tracking the re-run.
  function onAgentRetried(r: Review): void {
    if (disposed || (r.repo_id && r.repo_id !== repoId)) return;
    reviewGeneration++;
    review = r;
    history = upsertReviewInHistory(history, r);
    pollCount = 0;
    pollStale = false;
    schedulePoll();
  }

  let actionBusy: Record<string, 'approve' | 'decline' | 'edit'> = $state({});
  /** Comment id → the body being edited (a person's edit of the agent draft). */
  let editingBody: Record<string, string> = $state({});

  let showJiraPicker = $state(false);
  // The currently attached issue (persists across re-runs within this component)
  let attachedIssue = $state.raw<{ account_id: string; key: string; summary: string } | null>(null);

  // Free-text guidance for the review agents (e.g. "what to focus on"). Optional;
  // persists across re-runs within this component.
  let reviewContext = $state('');
  // On a completed review, collapse the Jira/focus inputs behind "Re-run review…".
  let rerunOptionsOpen = $state(false);

  let showConfig = $state(false);
  let repoCfg = $state.raw<RepoReviewConfigResp | null>(null);

  // Diff state for per-comment snippets: ONLY the files that carry a comment,
  // fetched per file through the PR diff cache shared with the Files tab
  // (PrDetail) — never the whole PR diff.
  let snippetFiles: Map<string, FileDiff> = $state.raw(new Map());
  let diffLoading = false;
  let diffAbort: AbortController | null = null;
  let reviewFetchAbort: AbortController | null = null;
  let reviewFetchInflight: Promise<Review | null> | null = null;
  const diffFailed = new Set<string>();
  const SNIPPET_INITIAL_FILE_CAP = 20;
  let historyLimit = $state(20);
  onDestroy(() => {
    diffAbort?.abort();
    reviewFetchAbort?.abort();
  });
  // Per-comment collapse state: true = expanded (default for draft)
  let diffExpanded: Record<string, boolean> = $state({});

  const MAX_POLLS = 600; // ~20 min at 2s — covers long multi-agent live reviews

  $effect(() => {
    rerunOptionsOpen = false;
    void load(repoId, prNumber);
    document.addEventListener('visibilitychange', handleVisibilityChange);
    return () => {
      if (pollTimer !== null) clearTimeout(pollTimer);
      document.removeEventListener('visibilitychange', handleVisibilityChange);
    };
  });

  // Subscribe to the reviewBus WS events. When a review_changed arrives for
  // the current PR's open review, immediately re-fetch the review (and, on
  // terminal status, also fetch findings + merge-readiness). This replaces the
  // fixed-interval poll for the running state as the primary progress channel.
  $effect(() => {
    // Access reviewBus.tick reactively so this re-runs on every tick.
    const _tick = reviewBus.tick;
    const evReviewId = reviewBus.reviewId;
    const evStatus = reviewBus.status;
    if (!evReviewId) return;
    // Only react when the event matches our open review or when this PR just
    // started a review (review may be null during the first tick). Read `review`
    // WITHOUT subscribing: refreshFromBus reassigns `review` (a fresh object on
    // every fetch), and if this effect tracked that read the write would
    // re-invalidate the effect and re-fire the fetch forever — a self-feeding
    // loop that hammered the endpoint and re-rendered the whole done-state panel
    // (findings + proof packs) until a hard reload. We only want to re-run on a
    // new reviewBus tick, never on our own review writes.
    const cur = untrack(() => review);
    if (cur && cur.id !== evReviewId) return;
    void refreshFromBus(evReviewId, evStatus);
  });

  // Keep draft-comment triage badges & merge readiness synced on finding updates.
  $effect(() => {
    const _tick = findingBus.tick, evId = findingBus.reviewId;
    if (_tick <= 0 || !evId) return;
    const cur = untrack(() => review);
    if (cur && cur.id === evId && cur.status === 'done') void loadFindingsAndReadiness(cur.id);
  });

  async function fetchLatestReview(generation: number): Promise<Review | null> {
    if (reviewFetchInflight) return reviewFetchInflight;
    const targetRepoId = repoId, targetPr = prNumber, ctl = new AbortController();
    reviewFetchAbort = ctl;
    const p = api.get<Review>(`/repos/${encodeURIComponent(targetRepoId)}/prs/${targetPr}/review`, ctl.signal)
      .then((r) => (disposed || generation !== reviewGeneration || ctl.signal.aborted || repoId !== targetRepoId || prNumber !== targetPr ? null : r))
      .finally(() => { if (reviewFetchAbort === ctl) reviewFetchAbort = null; if (reviewFetchInflight === p) reviewFetchInflight = null; });
    reviewFetchInflight = p;
    return p;
  }

  /** Re-fetch the review when the WS bus fires. */
  async function refreshFromBus(evReviewId: string, evStatus: string): Promise<void> {
    const generation = reviewGeneration, targetRepoId = repoId, targetPr = prNumber;
    try {
      const r = await fetchLatestReview(generation);
      if (!r || disposed || generation !== reviewGeneration || repoId !== targetRepoId || prNumber !== targetPr) return;
      adoptReview(r);
      pollStale = false;
      if (r.status !== 'running') {
        if (pollTimer !== null) { clearTimeout(pollTimer); pollTimer = null; }
        pollCount = 0;
        if (r.status === 'done') { void loadDiff(targetRepoId, targetPr); void loadFindingsAndReadiness(r.id); }
      }
    } catch { /* fall through to fallback poll */ }
  }

  /** Load the merge readiness and the comment triage for a completed review. */
  async function loadFindingsAndReadiness(reviewId: string): Promise<void> {
    const generation = reviewGeneration;
    const request = ++readinessRequest;
    const current = () => !disposed && generation === reviewGeneration && request === readinessRequest && review?.id === reviewId;
    // Only show the loading state on the FIRST load. This function is called on
    // every `review_changed` bus event (refreshFromBus); flipping the loading
    // flag on each background refetch made the merge-readiness box flicker
    // "Loading…" ↔ value. On refetches we keep the current value visible and
    // swap it in silently when the new data arrives.
    const firstLoad = mergeReadiness === null;
    if (firstLoad) {
      mergeReadinessLoading = true;
    }
    try {
      // A failed triage read only loses the badges / Post-all skips, never readiness.
      const [tr, mr] = await Promise.all([fetchTriage(reviewId).catch(() => null), api.get<MergeReadiness>(`/reviews/${encodeURIComponent(reviewId)}/merge-readiness`)]);
      if (!current()) return;
      triage = tr;
      mergeReadiness = mr;
      readinessError = null;
    } catch (e) {
      if (current()) readinessError = loadErrorText(e);
    } finally {
      if (current()) {
        mergeReadinessLoading = false;
      }
    }
  }

  async function load(rid: string, num: number): Promise<void> {
    const generation = ++reviewGeneration;
    if (typeof reviewFetchAbort !== 'undefined' && reviewFetchAbort) { reviewFetchAbort.abort(); reviewFetchAbort = null; }
    if (typeof reviewFetchInflight !== 'undefined') reviewFetchInflight = null;
    loading = true; loadError = null; pollCount = 0; pollStale = false;
    editingBody = {}; diffExpanded = {}; historyExpanded = {}; actionBusy = {};
    cancelPendingPostConfirm(); resetSnippets();
    review = null; history = []; lastAdopted = null; mergeReadiness = null; readinessError = null; triage = null;
    const stale = () => disposed || generation !== reviewGeneration || (typeof repoId === 'string' && rid !== repoId) || (typeof prNumber === 'number' && num !== prNumber);
    try {
      const runs = await api.get<Review[]>(`/repos/${encodeURIComponent(rid)}/prs/${num}/reviews`);
      if (stale()) return;
      const deduped = typeof dedupeReviews === 'function' ? dedupeReviews(runs) : runs;
      history = deduped;
      review = typeof selectActivePrReview === 'function' ? selectActivePrReview(deduped) : (deduped.find((r) => r.status === 'running') ?? deduped[0] ?? null);
      if (review?.status === 'running') schedulePoll();
      lastAdopted = review; historyLimit = 20;
      if (review?.status === 'done') {
        if (review.comments.length > 0) void loadDiff(rid, num);
        void loadFindingsAndReadiness(review.id);
      }
    } catch (e) {
      if (stale()) return;
      if (e instanceof ApiError && e.status === 404) { review = null; history = []; }
      else loadError = loadErrorText(e);
    } finally {
      if (!disposed && generation === reviewGeneration) loading = false;
    }
  }

  function resetSnippets(): void {
    diffAbort?.abort();
    diffAbort = null;
    diffLoading = false;
    diffFailed.clear();
    snippetFiles = new Map();
  }

  async function loadDiff(rid: string, num: number, onlyPaths?: string[]): Promise<void> {
    const r = review;
    if (!r || (diffLoading && !onlyPaths)) return;
    const cappedWant = collectSnippetPaths(r, snippetFiles, diffFailed, isDiffExpanded, SNIPPET_INITIAL_FILE_CAP, onlyPaths);
    if (cappedWant.length === 0) return;
    const wantSet = new Set(cappedWant);
    diffLoading = true;
    const ctl = new AbortController();
    diffAbort = ctl;
    const stale = () => disposed || ctl.signal.aborted || rid !== repoId || num !== prNumber;
    try {
      const sum = await prDiffSummary(rid, num, ctl.signal);
      if (stale()) return;
      const byPath = new Map(sum.files.map((f) => [f.path, f]));
      const files = cappedWant.map((p) => byPath.get(p)).filter((f): f is FileDiff => !!f && wantSet.has(f.path));
      const got = new Map(snippetFiles);
      for (let i = 0; i < files.length; i += 4) {
        const batchFiles = files.slice(i, i + 4);
        const batch = await Promise.all(
          batchFiles.map((f) =>
            f.hunks.length > 0 && !f.hunks_omitted
              ? Promise.resolve(f)
              : prDiffFile(rid, num, f, false, ctl.signal).catch((e: unknown) => {
                  if (isAbortError(e)) throw e;
                  return null;
                }),
          ),
        );
        if (stale()) return;
        let addedAny = false;
        for (let k = 0; k < batch.length; k++) {
          const f = batch[k];
          if (f && f.hunks.length > 0) { got.set(f.path, f); addedAny = true; }
          else diffFailed.add(batchFiles[k].path);
        }
        if (addedAny) snippetFiles = new Map(got);
      }
    } catch {
      // non-blocking: diff preview simply won't show
    } finally {
      if (diffAbort === ctl) {
        diffAbort = null;
        diffLoading = false;
      }
    }
  }

  function schedulePoll(delay?: number): void {
    if (pollTimer !== null) clearTimeout(pollTimer);
    if (disposed || cancelling || pollPaused || !isPageActive()) return;
    pollTimer = setTimeout(() => void poll(), delay ?? pollDelay(pollCount));
  }

  function pausePoll(): void { pollPaused = true; if (pollTimer !== null) { clearTimeout(pollTimer); pollTimer = null; } }
  function resumePoll(): void { pollPaused = false; if (!pollStale && review?.status === 'running') schedulePoll(0); }
  function handleVisibilityChange(): void { if (document.hidden || !isPageActive()) pausePoll(); else resumePoll(); }
  watchPageActive(isPageActive, pausePoll, resumePoll);

  function resumePolling(): void {
    pollCount = 0;
    pollStale = false;
    void poll();
  }

  async function poll(): Promise<void> {
    const generation = reviewGeneration, targetRepoId = repoId, targetPr = prNumber;
    if (pollCount >= MAX_POLLS) { pollStale = true; return; }
    pollCount++;
    try {
      const r = await api.get<Review>(`/repos/${encodeURIComponent(targetRepoId)}/prs/${targetPr}/review`);
      if (disposed || generation !== reviewGeneration || repoId !== targetRepoId || prNumber !== targetPr) return;
      pollStale = false;
      adoptReview(r);
      const anyActive = r.agents.some((a) => a.status === 'pending' || a.status === 'running' || a.status === 'waiting');
      if (r.status === 'running' || anyActive) {
        if (pollCount >= MAX_POLLS) pollStale = true; else schedulePoll();
      } else {
        pollCount = 0;
        if (r.status === 'done') { if (r.comments.length > 0) void loadDiff(targetRepoId, targetPr); void loadFindingsAndReadiness(r.id); }
      }
    } catch {
      if (!disposed && generation === reviewGeneration && repoId === targetRepoId && prNumber === targetPr) {
        if (pollCount >= MAX_POLLS) pollStale = true; else schedulePoll();
      }
    }
  }

  async function startReview(): Promise<void> {
    if (starting) return;
    const targetRepoId = repoId, targetPr = prNumber, generation = ++reviewGeneration;
    if (pollTimer !== null) clearTimeout(pollTimer);
    starting = true; rerunOptionsOpen = false; pollCount = 0; pollStale = false;
    resetSnippets(); mergeReadiness = null; readinessError = null; triage = null;
    try {
      const body: StartReviewReq = {};
      if (attachedIssue) { body.issue_account_id = attachedIssue.account_id; body.issue_key = attachedIssue.key; }
      const trimmedContext = reviewContext.trim();
      if (trimmedContext) body.context = trimmedContext;
      const newRun = await api.post<Review>(`/repos/${encodeURIComponent(targetRepoId)}/prs/${targetPr}/review`, body);
      if (disposed || generation !== reviewGeneration || repoId !== targetRepoId || prNumber !== targetPr) return;
      review = newRun; history = upsertReviewInHistory(history, newRun);
      if (review.status === 'running') schedulePoll();
    } catch (e) {
      if (!disposed && generation === reviewGeneration && repoId === targetRepoId && prNumber === targetPr) toastError('Couldn’t start review', e);
    } finally { if (!disposed && generation === reviewGeneration) starting = false; }
  }

  async function cancelReview(): Promise<void> {
    if (cancelling || !review || review.status !== 'running') return;
    const targetRepoId = repoId, targetPr = prNumber, targetReviewId = review.id, generation = ++reviewGeneration;
    if (pollTimer !== null) clearTimeout(pollTimer);
    cancelling = true;
    try {
      const updated = await api.post<Review>(`/reviews/${encodeURIComponent(targetReviewId)}/cancel`, {});
      if (disposed || generation !== reviewGeneration || repoId !== targetRepoId || prNumber !== targetPr) return;
      reviewGeneration++; review = updated; history = upsertReviewInHistory(history, updated);
      toasts.info('Review stopped');
    } catch (e) {
      if (!disposed && repoId === targetRepoId && prNumber === targetPr) toastError('Couldn’t stop the review', e);
    } finally {
      if (!disposed && repoId === targetRepoId && prNumber === targetPr) { cancelling = false; if (review?.status === 'running') schedulePoll(); }
    }
  }

  function openJiraPicker(): void {
    showJiraPicker = true;
  }

  function closeJiraPicker(): void {
    showJiraPicker = false;
  }

  function patchCommentInReview(r: Review, updated: ReviewComment): Review {
    return { ...r, comments: r.comments.map((x) => (x.id === updated.id ? updated : x)) };
  }

  // "Approving" a draft comment POSTS it to the PR on the provider under the
  // user's git account — outward-facing, so it confirms where / what / who.
  // The bulk "Post N drafts" path confirms ONCE for the batch.
  const currentRepo = $derived(
    git.allRepos.find((r) => r.id === repoId) ?? git.repos.find((r) => r.id === repoId) ?? null,
  );
  const ownership = $derived(resolveRepoOwnership(repoId, git.allRepos, git.repos, review?.repo_id ?? null));
  const repoLabel = $derived(currentRepo?.name ?? 'this repository');
  const prWhere = $derived(`${repoLabel} · PR #${prNumber}`);
  const PR_WHO = "The PR author and reviewers see it, posted under your git account.";

  const coverage = createReviewCoverage({
    get repoId() { return repoId; },
    get prNumber() { return prNumber; },
    get review() { return review; },
    get disposed() { return disposed; },
    get snippetFiles() { return snippetFiles; },
    get uniqueComments() { return uniqueComments; },
    adoptReview,
  });

  // Per-comment anchor overrides (OT-15.26)
  let anchorOverrides = $state.raw<Record<string, CommentAnchorOverridePayload>>({});
  let commentPostNotice = $state.raw<
    Record<string, { outdated?: boolean; needsFallback?: boolean; reason?: string; matchedExisting?: boolean }>
  >({});
  let reanchorInputs = $state.raw<Record<string, string>>({});

  const reviewedHeadSha = $derived(review?.scope_plan?.head_sha?.trim() || null);
  const reviewedBaseSha = $derived(review?.scope_plan?.base_sha?.trim() || null);

  function setCommentSideOverride(cid: string, side: 'old' | 'new'): void {
    anchorOverrides = {
      ...anchorOverrides,
      [cid]: { ...(anchorOverrides[cid] ?? {}), side },
    };
  }

  async function applyReanchor(c: ReviewComment): Promise<void> {
    const raw = (reanchorInputs[c.id] ?? '').trim();
    const parsed = Number.parseInt(raw, 10);
    if (!Number.isFinite(parsed) || parsed <= 0) {
      toasts.warn('Enter a valid line number to re-anchor');
      return;
    }
    const ok = await editComment(c, { line: parsed });
    if (ok) {
      anchorOverrides = {
        ...anchorOverrides,
        [c.id]: { ...(anchorOverrides[c.id] ?? {}), line: parsed },
      };
      const nextNotice = { ...commentPostNotice };
      delete nextNotice[c.id];
      commentPostNotice = nextNotice;
      toasts.success('Comment re-anchored', `${c.path ?? ''}:${parsed}`);
    }
  }

  function commentPreview(c: ReviewComment): string {
    const ov = anchorOverrides[c.id];
    const sideLabel = ov?.side ? ` [${ov.side === 'old' ? 'LEFT/old' : 'RIGHT/new'}]` : '';
    const lineNum = ov?.line ?? c.line;
    const loc = c.path !== null ? `${c.path}${lineNum !== null ? `:${lineNum}` : ''}${sideLabel} — ` : '';
    return `${loc}${c.body}`;
  }

  /** `quiet` (bulk post): no per-comment toasts — the caller reports one summary. */
  async function postComment(c: ReviewComment, confirmed = false, quiet = false): Promise<boolean> {
    if (c.id in editingBody) {
      if (!quiet) toasts.warn('Save your edit first', 'The comment has unsaved edits — Save or Cancel them before posting.');
      return false;
    }
    const tRepo = typeof repoId === 'string' ? repoId : '', tPr = typeof prNumber === 'number' ? prNumber : 0;
    const tRev = typeof review !== 'undefined' ? review?.id : undefined, tWhere = typeof prWhere === 'string' ? prWhere : '';
    const gen = typeof reviewGeneration === 'number' ? reviewGeneration : 0;
    const bound = () => !(typeof disposed === 'boolean' && disposed) && (typeof reviewGeneration !== 'number' || reviewGeneration === gen) && (typeof repoId !== 'string' || repoId === tRepo) && (typeof prNumber !== 'number' || prNumber === tPr) && (typeof review === 'undefined' || tRev === undefined || review?.id === tRev);
    const retry = c.state === 'approved' && !c.posted;
    // Use server-side receipt + side/author-aware reconciliation for single retries
    // (`POST /pr-review-comments/{id}/approve` with `reconcile: true`) instead of
    // short-circuiting with a client-side `GET /prs` + `PATCH mark_posted` shortcut
    // (OT-15.26). Keep `lookupOnPr` only as fallback when the server payload helper
    // is absent in isolated unit harnesses.
    if (retry && typeof buildApproveCommentPayload !== 'function') {
      const rec = { hit: false };
      if (await lookupOnPr(c, quiet, rec)) return rec.hit;
      if (!bound()) return false;
    }

    // Preview anchor + live-thread match before single-comment confirmation (OT-15.26).
    let previewInfo = '';
    if (!confirmed) {
      try {
        const previewPayload = buildApproveCommentPayload({
          comment: c,
          override: anchorOverrides[c.id],
          reviewedHeadSha,
          preview: true,
        });
        const pv = await api.post<ApproveCommentResponseLike>(
          `/pr-review-comments/${encodeURIComponent(c.id)}/approve`,
          previewPayload,
        );
        if (!bound()) return false;
        if (pv.outdated_needs_reanchor) {
          commentPostNotice = {
            ...commentPostNotice,
            [c.id]: {
              outdated: true,
              reason: pv.anchor?.outdated_reason ?? 'Anchor line is outdated on the current PR diff.',
            },
          };
          previewInfo = `\n\nWarning: ${pv.anchor?.outdated_reason ?? 'Anchor appears outdated — consider re-anchoring.'}`;
        } else if (pv.matched_existing) {
          previewInfo = '\n\nNote: A matching thread already exists on the PR and will be reconciled without duplicating.';
        } else if (pv.anchor?.commit_id) {
          previewInfo = `\n\nAnchor: ${pv.anchor.side ?? 'new'} side · commit ${pv.anchor.commit_id.slice(0, 10)}`;
        }
      } catch {
        /* Preview is best-effort; posting still enforces fail-closed server checks. */
      }
      const ok = await confirmOutward({
        verb: 'Post to PR', title: `Post comment to PR #${tPr}?`, where: tWhere, who: PR_WHO,
        what: `${retry ? `${commentPreview(c)}\n\nRetrying with live-PR thread reconciliation.` : commentPreview(c)}${previewInfo}`,
      });
      if (!ok || !bound()) return false;
    }

    actionBusy = { ...actionBusy, [c.id]: 'approve' };
    try {
      const payload = buildApproveCommentPayload({
        comment: c,
        override: anchorOverrides[c.id],
        reviewedHeadSha,
        reconcile: retry,
      });
      const updated = await api.post<ReviewComment & ApproveCommentResponseLike>(
        `/pr-review-comments/${encodeURIComponent(c.id)}/approve`,
        payload,
      );
      if (!bound()) return !!updated.posted;
      if (review) { review = patchCommentInReview(review, updated); if (history.length > 0) history = [review, ...history.slice(1)]; }

      if (!updated.posted && updated.needs_fallback_confirmation) {
        const reason = updated.post_error ?? 'The forge rejected the inline anchor for this comment.';
        commentPostNotice = {
          ...commentPostNotice,
          [c.id]: { outdated: true, needsFallback: true, reason },
        };
        if (!quiet) {
          const allowFallback = await confirmer.ask(
            `${reason}\n\nPost as a general PR comment referencing ${c.path ?? 'the file'}:${c.line ?? ''} instead, or cancel to re-anchor the line?`,
            {
              title: 'Inline anchor rejected',
              confirmLabel: 'Post as general PR comment',
            },
          );
          if (allowFallback && bound()) {
            const fbPayload = buildApproveCommentPayload({
              comment: c,
              override: anchorOverrides[c.id],
              reviewedHeadSha,
              reconcile: true,
              allowGeneralFallback: true,
            });
            const fbUpdated = await api.post<ReviewComment & ApproveCommentResponseLike>(
              `/pr-review-comments/${encodeURIComponent(c.id)}/approve`,
              fbPayload,
            );
            if (bound() && review) {
              review = patchCommentInReview(review, fbUpdated);
              if (history.length > 0) history = [review, ...history.slice(1)];
            }
            if (fbUpdated.posted) {
              const nextNotice = { ...commentPostNotice };
              delete nextNotice[c.id];
              commentPostNotice = nextNotice;
              toasts.success('Posted as general PR comment', tWhere);
              return true;
            }
          }
        }
        return false;
      }

      if (!updated.posted && updated.outdated_needs_reanchor) {
        const reason = updated.post_error ?? 'Comment line is outdated — re-anchor before posting.';
        commentPostNotice = {
          ...commentPostNotice,
          [c.id]: { outdated: true, reason },
        };
        if (!quiet) toasts.warn('Re-anchor required', reason);
        return false;
      }

      if (!updated.posted) {
        if (!quiet) toasts.error("Couldn’t post the comment", updated.post_error ?? `${tWhere} refused it — check the repository’s git account.`);
        return false;
      }

      const nextNotice = { ...commentPostNotice };
      delete nextNotice[c.id];
      commentPostNotice = nextNotice;
      if (!confirmed) {
        toasts.success(
          updated.matched_existing ? 'Reconciled with existing PR thread' : 'Comment posted',
          tWhere,
        );
      }
      return true;
    } catch (e) { if (!quiet && bound()) toastError('Couldn’t post the comment', e); return false; }
    finally { if (bound()) { const next = { ...actionBusy }; delete next[c.id]; actionBusy = next; } }
  }

  /** Retry guard: true when a copy of `c` is already on the PR (`reconciled.hit = true`) or lookup failed. */
  async function lookupOnPr(c: ReviewComment, quiet: boolean, reconciled?: { hit: boolean }): Promise<boolean> {
    const tRepo = typeof repoId === 'string' ? repoId : '', tPr = typeof prNumber === 'number' ? prNumber : 0;
    const tRev = typeof review !== 'undefined' ? review?.id : undefined, gen = typeof reviewGeneration === 'number' ? reviewGeneration : 0;
    const bound = () => !(typeof disposed === 'boolean' && disposed) && (typeof reviewGeneration !== 'number' || reviewGeneration === gen) && (typeof repoId !== 'string' || repoId === tRepo) && (typeof prNumber !== 'number' || prNumber === tPr) && (typeof review === 'undefined' || tRev === undefined || review?.id === tRev);
    try {
      const pr = await api.get<PrDetail>(`/repos/${encodeURIComponent(tRepo)}/prs/${tPr}`);
      if (!bound()) return true;
      const ov = typeof anchorOverrides !== 'undefined' ? anchorOverrides[c.id] : undefined;
      if (alreadyOnPr(c, pr.comments ?? [], {
        side: ov?.side ?? null,
        oldPath: ov?.old_path ?? null,
        requireOwnership: true,
      })) {
        if (reconciled) reconciled.hit = true;
        if (!quiet) toasts.info('Already on the PR', 'The earlier attempt did post this comment — not posting it again.');
        try {
          const updated = await api.patch<ReviewComment>(`/pr-review-comments/${encodeURIComponent(c.id)}`, { mark_posted: true });
          if (bound() && review) { review = patchCommentInReview(review, updated); if (history.length > 0) history = [review, ...history.slice(1)]; }
        } catch { /* Best effort: the guard above still blocks a duplicate next time. */ }
        return true;
      }
      return false;
    } catch (e) { if (!quiet && bound()) toastError('Couldn’t check the PR for this comment', e); return true; }
  }

  let postingAll = $state(false);
  const editingAny = $derived(Object.keys(editingBody).length > 0);
  function isPostable(c: ReviewComment): boolean { return c.state === 'draft' || (c.state === 'approved' && !c.posted); }

  const postPlan = $derived.by(() => postAllPlan(uniqueComments.filter(isPostable), triageIx));
  let postConfirm: { plan: PostAllPlan; done: (send: ReviewComment[] | null) => void } | null = $state(null);
  const FORGE: Record<string, string> = { github: 'GitHub', gitlab: 'GitLab', bitbucket: 'Bitbucket' };
  const forgeName = $derived(FORGE[currentRepo?.provider ?? ''] ?? '');
  async function postAllDrafts(): Promise<void> {
    if (editingAny) { toasts.warn('Save your edits first', 'Some comments have unsaved edits — Save or Cancel them before posting.'); return; }
    const tRepo = typeof repoId === 'string' ? repoId : '', tPr = typeof prNumber === 'number' ? prNumber : 0;
    const tRev = typeof review !== 'undefined' ? review?.id : undefined, tWhere = typeof prWhere === 'string' ? prWhere : '';
    const gen = typeof reviewGeneration === 'number' ? reviewGeneration : 0;
    const bound = () => !(typeof disposed === 'boolean' && disposed) && (typeof reviewGeneration !== 'number' || reviewGeneration === gen) && (typeof repoId !== 'string' || repoId === tRepo) && (typeof prNumber !== 'number' || prNumber === tPr) && (typeof review === 'undefined' || tRev === undefined || review?.id === tRev);
    const plan = postPlan;
    const drafts = await new Promise<ReviewComment[] | null>((done) => (postConfirm = { plan, done }));
    postConfirm = null;
    if (!drafts || drafts.length === 0 || !bound()) return;
    postingAll = true;
    try {
      const summary = await executeBulkPostWithReconcile(drafts, {
        overrides: anchorOverrides,
        reviewedHeadSha,
        reconcile: true,
        shouldStop: () => !bound(),
        canPost: (cid) => {
          const current = review?.comments.find((c) => c.id === cid);
          const confirmed = drafts.find((c) => c.id === cid);
          return !!current && !!confirmed && !current.posted && isPostable(current) &&
            current.body === confirmed.body && current.path === confirmed.path && current.line === confirmed.line;
        },
        sendApprove: (cid, payload) =>
          api.post<ReviewComment & ApproveCommentResponseLike>(
            `/pr-review-comments/${encodeURIComponent(cid)}/approve`,
            payload,
          ),
        confirmFallback: async (cid, reason) => {
          const item = drafts.find((d) => d.id === cid);
          return confirmer.ask(
            `${reason}\n\nPost comment on ${item?.path ?? 'this PR'}:${item?.line ?? ''} as a general PR comment instead?`,
            { title: 'Inline anchor rejected', confirmLabel: 'Post as general PR comment' },
          );
        },
        onUpdated: (resp) => {
          if (!bound() || !review) return;
          review = patchCommentInReview(review, resp as ReviewComment);
          if (history.length > 0) history = [review, ...history.slice(1)];
          if (resp.outdated_needs_reanchor || resp.needs_fallback_confirmation) {
            commentPostNotice = {
              ...commentPostNotice,
              [resp.id]: {
                outdated: !!resp.outdated_needs_reanchor,
                needsFallback: !!resp.needs_fallback_confirmation,
                reason: resp.post_error ?? 'Anchor requires re-anchoring or fallback confirmation.',
              },
            };
          }
        },
      });
      if (!bound()) return;
      const problemCount = summary.needs_reanchor.length + summary.needs_fallback.length + summary.failed.length;
      if (problemCount === 0 && !summary.interrupted) {
        toasts.success(
          `${plural(summary.acknowledged, 'comment')} posted`,
          summary.matched_existing > 0
            ? `${tWhere} (${summary.matched_existing} reconciled with existing threads)`
            : tWhere,
        );
      } else {
        const parts: string[] = [];
        if (summary.acknowledged > 0) parts.push(`${summary.acknowledged} posted`);
        if (summary.needs_reanchor.length > 0) parts.push(`${summary.needs_reanchor.length} need re-anchoring`);
        if (summary.needs_fallback.length > 0) parts.push(`${summary.needs_fallback.length} awaiting fallback confirmation`);
        if (summary.failed.length > 0) parts.push(`${summary.failed.length} failed`);
        if (summary.remaining_drafts.length > 0) parts.push(`${summary.remaining_drafts.length} kept as draft`);
        toasts.warn('Partial PR post', parts.join(' · '));
      }
    } finally { postingAll = false; }
  }

  async function declineComment(c: ReviewComment): Promise<void> {
    const tRepo = repoId, tPr = prNumber, tRev = review?.id, gen = reviewGeneration;
    const bound = () => !disposed && reviewGeneration === gen && repoId === tRepo && prNumber === tPr && review?.id === tRev;
    const req = await askDismissal(c);
    if (!req || !bound()) return;
    actionBusy = { ...actionBusy, [c.id]: 'decline' };
    try {
      const updated = await api.post<ReviewComment>(`/pr-review-comments/${encodeURIComponent(c.id)}/decline`, req);
      if (!bound()) return;
      if (review) { review = patchCommentInReview(review, updated); history = upsertReviewInHistory(history, review); void loadFindingsAndReadiness(review.id); }
      toasts.info(req.dismiss === 'waived' ? 'Declined — won’t fix' : 'Declined — not a problem');
    } catch (e) { if (bound()) toastError('Couldn’t decline comment', e); }
    finally { if (bound()) { const next = { ...actionBusy }; delete next[c.id]; actionBusy = next; } }
  }

  async function editComment(c: ReviewComment, req: EditReviewCommentReq): Promise<boolean> {
    const tRepo = repoId, tPr = prNumber, tRev = review?.id, gen = reviewGeneration;
    const bound = () => !disposed && reviewGeneration === gen && repoId === tRepo && prNumber === tPr && review?.id === tRev;
    actionBusy = { ...actionBusy, [c.id]: 'edit' };
    try {
      const updated = await api.patch<ReviewComment>(`/pr-review-comments/${encodeURIComponent(c.id)}`, req);
      if (!bound()) return false;
      if (review) { review = patchCommentInReview(review, updated); history = upsertReviewInHistory(history, review); if (req.restore_draft) void loadFindingsAndReadiness(review.id); }
      return true;
    } catch (e) { if (bound()) toastError(req.restore_draft ? 'Couldn’t restore the comment' : 'Couldn’t save the edit', e); return false; }
    finally { if (bound()) { const next = { ...actionBusy }; delete next[c.id]; actionBusy = next; } }
  }

  function stopEditing(id: string): void {
    const next = { ...editingBody };
    delete next[id];
    editingBody = next;
  }

  const onEditKey = (e: KeyboardEvent, c: ReviewComment): void =>
    handleEditKeydown(e, { busy: !!actionBusy[c.id], onCancel: () => stopEditing(c.id), onSave: () => void saveEdit(c) });
  function openLoc(e: MouseEvent, path: string, line: number | null): void {
    if (e.shiftKey) { void copyWithToast(line !== null ? `${path}:${line}` : path, 'Location'); return; }
    void prFilesBridge.open(prFilesKey(repoId, prNumber), path, line);
  }

  async function saveEdit(c: ReviewComment): Promise<void> {
    const body = (editingBody[c.id] ?? '').trim();
    if (body === '') {
      toasts.error('Comment can’t be empty');
      return;
    }
    if (body === c.body.trim() || (await editComment(c, { body }))) stopEditing(c.id);
  }

  // --- Config modal ---

  // Load the repo's binding once (and on repo change) so the panel can badge
  // an active override next to the Configure buttons.
  $effect(() => {
    const rid = repoId;
    let live = true;
    repoCfg = null;
    void api
      .get<RepoReviewConfigResp>(`/repos/${encodeURIComponent(rid)}/review-config`)
      .then((r) => { if (live && !disposed && rid === repoId) repoCfg = r; })
      .catch(() => {});
    return () => { live = false; };
  });

  /** Short badge text for an active repo override ('' = none). */
  const repoCfgBadge = $derived(repoReviewConfigBadge(repoCfg));

  function openConfig(): void {
    showConfig = true;
  }

  function closeConfig(): void {
    showConfig = false;
  }

  // --- Diff snippet helpers ---
  const getSnippetLines = (c: ReviewComment): DiffLine[] | null => snippetLinesFor(c, snippetFiles);

  function isDiffExpandedDefault(c: ReviewComment): boolean {
    return c.state === 'draft';
  }

  function toggleDiff(id: string, defaultExpanded: boolean, path?: string | null): void {
    const next = !(id in diffExpanded ? diffExpanded[id] : defaultExpanded);
    diffExpanded = { ...diffExpanded, [id]: next };
    if (next && path && !snippetFiles.has(path) && !diffFailed.has(path)) {
      void loadDiff(repoId, prNumber, [path]);
    }
  }

  function isDiffExpanded(id: string, defaultExpanded: boolean): boolean {
    return id in diffExpanded ? diffExpanded[id] : defaultExpanded;
  }

  const approvedCount = $derived.by(() => {
    return uniqueComments.filter((c: ReviewComment) => c.state === 'approved' && c.posted).length;
  });
  const draftCount = $derived.by(() => {
    return uniqueComments.filter((c: ReviewComment) => c.state === 'draft').length;
  });
  const postableCount = $derived(postPlan.send.length + postPlan.unverified.length);
  const totalCount = $derived(uniqueComments.length);
  /** Who drafted the comments: the summarizer (last agent row) plus the lenses
   *  it merged. Null for reviews without agent rows. */
  const draftedBy = $derived.by(() => {
    const ag = review?.agents ?? [];
    if (ag.length === 0) return null;
    const summ = ag[ag.length - 1];
    const reviewers = ag.length > 1 ? ag.slice(0, -1) : ag;
    const lenses = [...new Set(reviewers.map((a) => a.lens ?? a.name).filter((n) => n.trim() !== ''))];
    return { provider: summ.provider, model: summ.model, lenses };
  });

  /** Format an ISO timestamp as "X ago" */
  // The shared, self-ticking relative time (lib/stores/now) — no local formatter.
  const timeAgo = (iso: string): string => rel(iso);

  function toggleHistoryRun(idx: number): void {
    historyExpanded = { ...historyExpanded, [idx]: !historyExpanded[idx] };
  }
  $effect(() => registry.register(`pr-review:${repoId}:${prNumber}`, loading || loadError ? [] : [
    review?.status === 'running'
      ? { id: `review.stop.${repoId}.${prNumber}`, title: 'Stop PR review', group: 'Git', keywords: 'review findings pr', disabled: cancelling, run: cancelReview }
      : { id: `review.start.${repoId}.${prNumber}`, title: 'Send PR to review agents', group: 'Git', keywords: 'review findings pr', disabled: starting, run: startReview },
    ...(review?.status === 'done' && postableCount > 0 ? [{ id: `review.post.${repoId}.${prNumber}`, title: `Post ${postableCount} review comments to PR…`, group: 'Git', keywords: 'review findings pr', disabled: postingAll || editingAny, run: postAllDrafts }] : []),
  ]));
</script>

{#snippet reviewInputs()}
  <ReviewInputs bind:attachedIssue bind:reviewContext {openJiraPicker} />
{/snippet}
{#snippet reviewLaunchControls()}
      {@render reviewInputs()}
      <button class="btn small ghost rp-cfg-btn" onclick={openConfig}>
        <Icon name="gear" size={12} /> Configure agents…
        {#if repoCfgBadge !== ''}
          <span class="chip rp-cfg-chip" title="This repository has its own review config">{repoCfgBadge}</span>
        {/if}
      </button>
  <div class="rp-launch-action">
    <button class="btn primary" disabled={starting} onclick={startReview}>{starting ? 'Starting…' : 'Send to review agents'}</button>
  </div>
{/snippet}

<div class="rp">
  {#if loading}
    <Skeleton rows={4} height={36} label="the review" />
  {:else if loadError}
    <LoadState what="this pull request’s reviews" error={loadError} empty onretry={() => void load(repoId, prNumber)} />
  {:else if !review}
    <div class="rp-no-review">
      <EmptyState
        icon="zap"
        title="No review yet"
        body="Run AI agents to analyze the diff and generate draft comments."
      />
      {@render reviewLaunchControls()}
    </div>
  {:else if review.status === 'running'}
    <div class="rp-running-header">
      {#if pollStale}
        <Icon name="warning" size={16} />
        <span class="rp-running-title">Status updates paused</span>
      {:else}
        <span class="spinner" style="--spinner-size: 18px" aria-hidden="true"></span>
        <span class="rp-running-title">Reviewing…</span>
      {/if}
      <span class="grow"></span>
      <button
        class="btn small ghost rp-cancel-btn"
        disabled={cancelling}
        onclick={cancelReview}
        data-testid="review-cancel"
      >
        <Icon name="stop" size={12} /> {cancelling ? 'Stopping…' : 'Stop review'}
      </button>
      <button class="btn small ghost" onclick={openConfig}><Icon name="gear" size={12} /> Configure…</button>
    </div>
    {#if pollStale}
      <ReviewPollStale message="Live status checks stopped after waiting a long time. The review may still be running." onretry={resumePolling} />
    {/if}
    <!-- Live agent cards (shared with the local review) -->
    {#if review.agents && review.agents.length > 0}
      <ReviewScope {review} />
      <ReviewAgents {review} view="running" workspaceId={ownership.workspaceId ?? ''} onretried={onAgentRetried} />
    {:else}
      <p class="dim" style="font-size: var(--fs-s);padding:8px 0">Agents starting…</p>
    {/if}
  {:else if review.status === 'cancelled'}
    <div class="rp-error card" data-testid="review-cancelled">
      <Icon name="x" size={14} />
      <span class="rp-error-msg">Review canceled.</span>
    </div>
    {@render reviewLaunchControls()}
  {:else if review.status === 'error'}
    <ReviewScope {review} />
    <CoverageBar {coverage} failed />
    <ReviewAgents {review} view="done" workspaceId={ownership.workspaceId ?? ''} onretried={onAgentRetried} />
    <ReviewIncomplete {review} />
    {@render reviewLaunchControls()}
  {:else}
    <!-- status === 'done' -->
    <div class="rp-header">
      <span class="rp-stats">
        <span class="rp-stat">{plural(totalCount, 'comment')}</span>
        {#if review.summary_fallback}
          <span
            class="chip warn rp-fallback-badge"
            title={summaryFallbackTitle(summaryFallback(review.agents))}
          >
            deterministic fallback ({summaryFallback(review.agents).provider} summary not used)
          </span>
        {/if}
        {#if approvedCount > 0}
          <span class="chip ok">{approvedCount} posted</span>
        {/if}
        {#if draftCount > 0}
          <span class="chip">{draftCount} draft</span>
        {/if}
      </span>
      {#if postableCount > 1}
        <button
          class="btn small"
          disabled={postingAll || editingAny}
          title={editingAny ? 'Save or cancel the open edits first' : undefined}
          data-testid="rp-post-all"
          onclick={() => void postAllDrafts()}
        >
          {postingAll ? 'Posting…' : `Post ${postableCount} comments to PR…`}
        </button>
      {/if}
      <button class="btn small ghost" onclick={openConfig}>
        <Icon name="gear" size={12} /> Configure…
        {#if repoCfgBadge !== ''}
          <span class="chip rp-cfg-chip" title="This repository has its own review config">{repoCfgBadge}</span>
        {/if}
      </button>
      <FixReviewButton {review} />
      <button
        class="btn small ghost"
        aria-expanded={rerunOptionsOpen}
        disabled={starting}
        onclick={() => (rerunOptionsOpen = !rerunOptionsOpen)}
      >
        <Icon name="refresh" size={12} /> Re-run review…
      </button>
    </div>
    {#if pollStale}
      <ReviewPollStale message="Live status checks stopped after waiting a long time. A retried agent may still be running." onretry={resumePolling} />
    {/if}
    {#if !shouldCollapseReviewInputs(review.status, rerunOptionsOpen)}
      <div class="rp-rerun-panel card">
        {@render reviewInputs()}
        <div class="rp-rerun-actions">
          <button class="btn small primary" disabled={starting} onclick={startReview}>
            <Icon name="refresh" size={12} /> {starting ? 'Starting…' : 'Run review'}
          </button>
          <button class="btn small ghost" disabled={starting} onclick={() => (rerunOptionsOpen = false)}>Cancel</button>
        </div>
      </div>
    {/if}

    <ReviewMergeGate {review} readiness={mergeReadiness} loading={mergeReadinessLoading} error={readinessError}
      onretry={() => review && void loadFindingsAndReadiness(review.id)} />

    <CoverageBar {coverage} />

    <div class="rp-findings-section">
      <h3 class="rp-findings-title">Findings</h3>
      <FindingsBoard
        reviewId={review.id}
        {repoId}
        workspaceId={ownership.workspaceId ?? ''}
        actionsDisabled={!ownership.verified}
        actionsDisabledReason={ownership.reason}
        reviewedRevision={reviewedHeadSha ?? 'HEAD'}
        reviewedBaseRevision={reviewedBaseSha}
        sourceBranch={coverage.prSourceBranch}
        diffPaths={coverage.reviewDiffPaths}
        omittedPaths={coverage.reviewOmittedPaths}
        fileLineBounds={coverage.reviewFileLineBounds}
        baseFileLineBounds={coverage.reviewBaseFileLineBounds}
        reviewAgents={review.agents}
      />
    </div>

    <!-- Per-agent breakdown: open each agent’s (archived) session + its own
         findings. Shared with the local review; excludes the summarizer. -->
    <ReviewScope {review} />
    {#if review.agents.length > 1}
      <ReviewAgents {review} view="done" workspaceId={ownership.workspaceId ?? ''} onretried={onAgentRetried} />
    {/if}

    {#if uniqueComments.length === 0}
      <p class="dim" style="font-size: var(--fs-s); padding: 16px 0">No comments generated.</p>
    {:else}
      {#if draftedBy}
        <!-- Attribution: the comments are the summarizer’s merge of every
             lens (per-comment origin isn’t recorded), and stay drafts here
             until a person posts them. -->
        <p class="rp-attrib" data-testid="rp-attrib">
          <ProviderIcon provider={draftedBy.provider} size={12} />
          <span>
            Drafted by Otto’s review ({draftedBy.provider}{draftedBy.model ? ` · ${draftedBy.model}` : ''}){draftedBy.lenses.length > 0 ? ` from ${draftedBy.lenses.join(', ')}` : ''}. Nothing reaches the PR until you post it.
          </span>
        </p>
      {/if}
      <div class="rp-list">
        {#each uniqueComments as c (c.id)}
          {@const snippetLines = getSnippetLines(c)}
          {@const defaultExpanded = isDiffExpandedDefault(c)}
          {@const expanded = isDiffExpanded(c.id, defaultExpanded)}
          <div class="rp-comment card">
            <div class="rp-comment-head">
              <span class="severity-chip sev-{c.severity}">{c.severity}</span>
              <AgentChip title={draftedBy ? `Drafted by ${draftedBy.provider}${draftedBy.model ? ` · ${draftedBy.model}` : ''}` : 'Drafted by review agent'} />
              <span class="rp-comment-time dim" title={fmtLocalDateTime(review.created_at)}>{timeAgo(review.created_at)}</span>
              {#if c.path !== null}
                <button type="button" class="mono rp-loc rp-loc-btn" dir="ltr" title="Open {c.path}{c.line !== null ? `:${c.line}` : ''} in Files tab (Shift-click to copy)" onclick={(e) => openLoc(e, c.path!, c.line)}>{c.path}{c.line !== null ? `:${c.line}` : ''}</button>
                {#if c.line !== null && (c.state === 'draft' || (c.state === 'approved' && !c.posted))}
                  <select
                    class="input rp-side-select"
                    aria-label={`Diff side for comment on ${c.path}:${c.line}`}
                    value={anchorOverrides[c.id]?.side ?? 'new'}
                    onchange={(e) =>
                      setCommentSideOverride(
                        c.id,
                        (e.currentTarget as HTMLSelectElement).value as 'old' | 'new',
                      )}
                  >
                    <option value="new">New (RIGHT)</option>
                    <option value="old">Old (LEFT)</option>
                  </select>
                {/if}
              {/if}
              <ReviewCommentTriage comment={c} triage={triageIx.get(c.id)} />
              <span class="grow"></span>
              {#if c.state === 'draft'}
                <button
                  class="btn small rp-comment-action"
                  disabled={!!actionBusy[c.id] || postingAll || c.id in editingBody}
                  data-testid="rp-post-comment"
                  title={c.id in editingBody ? 'Save or cancel your edit first' : `Post this comment to ${prWhere}`}
                  onclick={() => void postComment(c)}
                >
                  {actionBusy[c.id] === 'approve' ? 'Posting…' : 'Post to PR…'}
                </button>
                {#if !(c.id in editingBody)}
                  <button
                    class="btn small rp-comment-action ghost"
                    disabled={!!actionBusy[c.id] || postingAll}
                    data-testid="rp-edit-comment"
                    title="Edit the drafted text before posting"
                    onclick={() => (editingBody = { ...editingBody, [c.id]: c.body })}
                  >
                    Edit
                  </button>
                {/if}
                <button
                  class="btn small rp-comment-action ghost"
                  disabled={!!actionBusy[c.id] || postingAll}
                  onclick={() => declineComment(c)}
                >
                  {actionBusy[c.id] === 'decline' ? 'Declining…' : 'Decline'}
                </button>
              {:else if c.state === 'approved' && c.posted}
                <span class="chip ok rp-badge">
                  <Icon name="check" size={12} /> posted
                </span>
              {:else if c.state === 'approved'}
                <span class="chip rp-badge dim" title="Approved in Otto, but the provider refused the post">not posted</span>
                <button
                  class="btn small rp-comment-action"
                  disabled={!!actionBusy[c.id] || postingAll}
                  data-testid="rp-retry-post"
                  title="Post this comment to {prWhere} again"
                  onclick={() => void postComment(c)}
                >
                  {actionBusy[c.id] === 'approve' ? 'Posting…' : 'Retry post…'} <!-- ui-guards: allow — an action retry (re-post), not a failed load -->
                </button>
              {:else}
                <span class="chip rp-badge dim">declined</span>
                {#if !c.posted}
                  <button
                    class="btn small rp-comment-action ghost"
                    disabled={!!actionBusy[c.id]}
                    data-testid="rp-restore-comment"
                    title="Move this comment back to draft"
                    onclick={() => void editComment(c, { restore_draft: true })}
                  >
                    {actionBusy[c.id] === 'edit' ? 'Restoring…' : 'Restore to draft'}
                  </button>
                {/if}
              {/if}
            </div>
            {#if c.state === 'draft' && c.id in editingBody}
              <textarea dir="auto"
                class="rp-edit-body"
                rows={5}
                aria-label="Comment text"
                data-testid="rp-edit-body"
                onkeydown={(e) => onEditKey(e, c)}
                bind:value={editingBody[c.id]}
              ></textarea>
              <div class="rp-edit-actions">
                <button class="btn small" disabled={!!actionBusy[c.id]} title="Save edit (⌘↵)" onclick={() => void saveEdit(c)}>
                  {actionBusy[c.id] === 'edit' ? 'Saving…' : 'Save'}
                </button>
                <button class="btn small ghost" disabled={!!actionBusy[c.id]} title="Cancel edit (Esc)" onclick={() => stopEditing(c.id)}>
                  Cancel
                </button>
              </div>
            {:else}
              <div class="rp-comment-body md-body">
                <!-- renderPrMarkdown (lib/md renderMarkdownGfm) sanitizes output via allowlist -->
                {@html renderPrMarkdown(c.body)}
              </div>
            {/if}

            {#if commentPostNotice[c.id] && !c.posted}
              <AnchorNotice
                reason={commentPostNotice[c.id].reason}
                canReanchor={c.path !== null}
                line={reanchorInputs[c.id] ?? (c.line !== null ? String(c.line) : '')}
                busy={!!actionBusy[c.id]}
                onlinechange={(next) => (reanchorInputs = { ...reanchorInputs, [c.id]: next })}
                onapply={() => void applyReanchor(c)}
              />
            {/if}

            <!-- Diff snippet -->
            {#if snippetLines !== null || (c.path !== null && c.line !== null && !snippetFiles.has(c.path) && !diffFailed.has(c.path))}
              <DiffSnippet
                line={c.line}
                {snippetLines}
                {expanded}
                ontoggle={() => toggleDiff(c.id, defaultExpanded, c.path)}
              />
            {/if}
          </div>
        {/each}
      </div>
    {/if}
  {/if}

  <!-- Past reviews history (excluding the active review) -->
  {#if pastHistory.length > 0}
    {@const headerOpen = !!historyExpanded['_header' as unknown as number]}
    <div class="rp-history">
      <button
        class="rp-history-toggle"
        onclick={() => { historyExpanded = { ...historyExpanded, ['_header' as unknown as number]: !headerOpen }; }}
        aria-expanded={headerOpen}
      >
        <Icon name={headerOpen ? 'chevronDown' : 'chevronRight'} size={12} /> Past reviews ({pastHistory.length})
      </button>
      {#if headerOpen}
        <div class="rp-history-list">
          {#each pastHistory.slice(0, historyLimit) as run, i (run.id)}
            {@const isOpen = !!historyExpanded[i]}
            <div class="rp-history-run card">
              <button
                class="rp-history-run-header"
                onclick={() => toggleHistoryRun(i)}
                aria-expanded={isOpen}
              >
                <span class="dim" style="font-size: var(--fs-xs)">{timeAgo(run.created_at)}</span>
                <StatusBadge status={runStatus(run.status)} />
                {#if run.agents && run.agents.length > 0}
                  <span class="dim" style="font-size:var(--fs-xs)">{run.agents.filter(a => a.status === 'done').length}/{run.agents.length} agents</span>
                {/if}
                <span class="dim" style="font-size:var(--fs-xs)">{plural(run.comments.length, 'comment')}</span>
                <span class="grow"></span>
                <span class="dim" aria-hidden="true"><Icon name={isOpen ? 'chevronDown' : 'chevronRight'} size={12} /></span>
              </button>
              {#if isOpen}
                <div class="rp-history-run-body">
                  {#if run.comments.length === 0}
                    <p class="dim" style="font-size: var(--fs-xs);padding:4px 0">No comments for this run.</p>
                  {:else}
                    {#each run.comments as c (c.id)}
                      <div class="rp-comment card rp-history-comment">
                        <div class="rp-comment-head">
                          <span class="severity-chip sev-{c.severity}">{c.severity}</span>
                          <AgentChip title="Drafted by review agent" />
                          <span class="rp-comment-time dim" title={fmtLocalDateTime(run.created_at)}>{timeAgo(run.created_at)}</span>
                          {#if c.path !== null}
                            <button type="button" class="mono rp-loc rp-loc-btn" dir="ltr" title="Open {c.path}{c.line !== null ? `:${c.line}` : ''} in Files tab (Shift-click to copy)" onclick={(e) => openLoc(e, c.path!, c.line)}>{c.path}{c.line !== null ? `:${c.line}` : ''}</button>
                          {/if}
                          <span class="grow"></span>
                          {#if c.state === 'approved' && c.posted}
                            <span class="chip ok rp-badge"><Icon name="check" size={12} /> posted</span>
                          {:else if c.state === 'approved'}
                            <span class="chip rp-badge dim">not posted</span>
                          {:else if c.state === 'declined'}
                            <span class="chip rp-badge dim">declined</span>
                          {:else}
                            <span class="chip rp-badge dim">draft</span>
                          {/if}
                        </div>
                        <div class="rp-comment-body md-body">
                          <!-- renderPrMarkdown (lib/md renderMarkdownGfm) sanitizes output via allowlist -->
                          {@html renderPrMarkdown(c.body)}
                        </div>
                      </div>
                    {/each}
                  {/if}
                </div>
              {/if}
            </div>
          {/each}
          {#if pastHistory.length > historyLimit}
            <button type="button" class="btn small ghost" onclick={() => (historyLimit += 20)}>
              Show older reviews ({pastHistory.length - historyLimit} more)
            </button>
          {/if}
        </div>
      {/if}
    </div>
  {/if}
</div>

<!-- Configure agents modal -->
{#if showConfig}
  <ReviewConfigModal {repoId} onclose={closeConfig} onupdated={(rc) => (repoCfg = rc)} />
{/if}

{#if postConfirm}
  <PostCommentsConfirm plan={postConfirm.plan} where={`${prWhere}${forgeName ? ` on ${forgeName}` : ''}`} who={PR_WHO} onclose={postConfirm.done} />
{/if}

<!-- Jira story picker modal -->
{#if showJiraPicker}
  <Modal title="Attach story" width={520} onclose={closeJiraPicker}>
    {#snippet children()}
      <JiraIssuePicker onpick={(iss) => { attachedIssue = iss; closeJiraPicker(); }} />
    {/snippet}
    {#snippet footer()}
      <button class="btn ghost" onclick={closeJiraPicker}>Cancel</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .rp {
    padding: 4px 0 32px;
  }

  /* Findings workflow board section */
  .rp-findings-section {
    margin: 12px 0;
    padding-top: 10px;
    border-top: 1px solid var(--border);
  }
  .rp-findings-title {
    font-size: var(--fs-s);
    font-weight: 600;
    margin: 0 0 4px;
  }

  /* No-review state with configure button */
  .rp-no-review {
    position: relative;
  }
  .rp-cfg-btn {
    margin-block-start: 8px;
    font-size: var(--fs-xs);
  }

  /* Running state */
  .rp-running-header {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 12px 0 10px;
    flex-wrap: wrap;
  }
  .rp-running-title {
    font-size: var(--fs-m);
    font-weight: 600;
  }

  /* Error state */
  .rp-error {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 12px 14px;
    color: var(--danger);
    margin-top: 8px;
  }
  .rp-error-msg {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
    font-size: var(--fs-s);
  }

  /* Done: header row */
  .rp-header {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-bottom: 12px;
    flex-wrap: wrap;
  }
  .rp-stats {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: 1;
    flex-wrap: wrap;
    min-width: 0;
  }
  .rp-stat {
    font-size: var(--fs-s);
    font-weight: 600;
  }

  /* Comment list */
  .rp-attrib {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 4px 0 8px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .rp-list {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .rp-rerun-panel {
    padding: 8px 12px;
    margin-block-end: 12px;
  }
  .rp-rerun-actions {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-block-start: 8px;
  }
  .rp-comment {
    padding: 10px 14px;
    border-inline-start: 2px solid var(--border-strong);
  }
  .rp-side-select {
    font-size: var(--fs-xs);
    padding-block: 2px;
    padding-inline: 4px;
  }
  .rp-comment-time {
    font-size: var(--fs-xs);
    white-space: nowrap;
  }
  .rp-comment-head {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 6px;
    flex-wrap: wrap;
  }
  .rp-edit-body {
    inline-size: 100%;
    box-sizing: border-box;
    font: inherit;
    font-size: var(--fs-s);
    line-height: 1.55;
    resize: vertical;
  }
  .rp-edit-actions {
    display: flex;
    gap: 6px;
    margin-block-start: 6px;
  }
  .rp-comment-body {
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.55;
    overflow-wrap: anywhere;
  }
  .rp-comment-body :global(> :first-child) { margin-block-start: 0; }
  .rp-comment-body :global(> :last-child) { margin-block-end: 0; }
  .rp-comment-body :global(p) { margin-block: 4px; }
  .rp-comment-body :global(pre) { margin-block: 6px; padding: 8px 10px; font-size: var(--fs-xs); }
  .rp-comment-body :global(code) { font-size: var(--fs-xs); }
  .rp-comment-body :global(pre code) { font-size: inherit; }
  .rp-comment-body :global(ul),
  .rp-comment-body :global(ol) { margin-block: 4px; padding-inline-start: 18px; }
  .rp-comment-body :global(img) { max-width: 100%; height: auto; }
  .rp-loc { overflow-wrap: anywhere; font-size: var(--fs-xs); color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: normal; max-width: 100%; }
  .rp-loc-btn { border: none; background: none; padding: 0; color: var(--accent-text); cursor: pointer; text-align: start; }
  .rp-loc-btn:hover { text-decoration: underline; }
  .rp-badge { font-size: var(--fs-xs); display: inline-flex; align-items: center; gap: 2px; }
  .severity-chip { display: inline-block; padding: 2px 6px; border-radius: var(--radius-s); font-size: var(--fs-xs); font-weight: 600; letter-spacing: .06em; text-transform: uppercase; }
  .sev-info { background: var(--info-soft); color: var(--info); }
  .sev-warn { background: var(--warning-soft); color: var(--warning); }
  .sev-bug {
    background: var(--danger-soft);
    color: var(--danger);
  }

  /* Override badge on the Configure buttons */
  .rp-cfg-chip {
    margin-inline-start: 6px;
    max-width: 140px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .grow {
    flex: 1;
  }

  /* ── Mobile + tablet (≤1024px) ──────────────────────────────────────────────
     ReviewPanel is a single vertical flow inside the PR detail's own scroll
     container, so the work here is: (1) the per-comment diff snippet must WRAP
     rather than scroll a fixed-width code block off the page, (2) dense button
     rows (header, comment actions) wrap and get real touch height, and (3) the
     "Configure agents" button stops overlapping the empty-state on a phone.
     Desktop (≥1025) keeps the compact 22px buttons + horizontally-scrolled
     diff snippet untouched. */
  @media (max-width: 1024px) {
    /* Action .btn hit areas come from the global coarse-pointer rule (app.css). */
    .rp-loc { max-width: 100%; }
    /* The "Past reviews" disclosure is a zero-padding text button — give it real
       tap height. */
    .rp-history-toggle { padding: 6px 0; min-height: var(--hit-min); }
  }
  @media (max-width: 640px) {
    /* The absolutely-positioned Configure button collides with the empty-state
       title on a narrow phone — drop it back into normal flow, full-width. */
    .rp-cfg-btn {
      position: relative; inset: auto;
      width: 100%;
      margin-top: 8px;
      min-height: var(--hit-min);
    }
    .rp-comment-action { flex: 1 1 auto; }
  }

  /* History section */
  .rp-history { margin-top: 20px; border-top: 1px solid var(--border); padding-top: 10px; }
  .rp-history-toggle { display: inline-flex; align-items: center; gap: 4px; background: none; border: none; cursor: pointer; font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); padding: 0; line-height: 1.4; }
  .rp-history-toggle:hover { color: var(--text); }
  .rp-history-list { display: flex; flex-direction: column; gap: 6px; margin-top: 8px; }
  .rp-history-run { padding: 0; overflow: hidden; }
  .rp-history-run-header { display: flex; align-items: center; gap: 8px; width: 100%; background: none; border: none; cursor: pointer; padding: 8px 12px; text-align: start; flex-wrap: wrap; }
  .rp-history-run-header:hover { background: var(--hover); }
  .rp-history-run-body { padding: 4px 8px 8px; display: flex; flex-direction: column; gap: 6px; }
  .rp-history-comment { padding: 8px 12px; opacity: 0.85; }
  .rp-launch-action { margin-block-start: 12px; }
</style>
