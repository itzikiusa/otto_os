<script lang="ts">
  import { rightPanel } from '../../lib/stores/rightPanel.svelte';
  import { intended, reportAction } from '../../lib/receipts/send';
  import { onDestroy, untrack, type Snippet } from 'svelte';
  import { api, isAbortError } from '../../lib/api/client';
  import type { CommitInfo, DiffResp, GitAccount, MergeStrategy, NewPrCommentReq, PrChecksResp, PrComment, PrCommit, PrDetail, PrSummary } from '../../lib/api/types';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { git } from '../../lib/stores/git.svelte';
  import { router } from '../../lib/router.svelte';
  import { buildBrowserRoute, detectPreviewUrls } from './gitQuickJump';
  import { confirmOutward } from '../../lib/confirmOutward';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { renderPrMarkdown } from './prMarkdown';
  import { openExternal } from '../../lib/external';
  import { loadErrorText } from '../../lib/loadError';
  import { rel } from '../../lib/stores/now.svelte';
  import { pollWhileVisible } from '../../lib/poll'; import { syncPollerWithPageActive, usePageActive } from '../../lib/pageActive.svelte'; const isPageActive = usePageActive();
  import DiffViewer from './DiffViewer.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { prCommitViewedKey, prFilesBridge, prFilesKey, publishPrFiles } from './prFilesBridge.svelte';
  import PrReviewButtons from './PrReviewButtons.svelte';
  import { myGitHandles } from './myGitHandles.svelte';
  import { createReviewReconciler, myReview, withMyReview } from './pr-review-state';
  import { prAgentBridge, type PrAgentKind } from './pr-agent-bridge.svelte';
  import { openReviewDoneSlack } from './pr-slack';
  import { notePrHead, onPrWhitespaceChange, prDiffFileLoader, prDiffHead, prDiffSummary, prIgnoreWhitespace, repoDiffFileLoader } from '../../lib/diff/diff-load';
  import PrConversation from './PrConversation.svelte';
  import { providePrCommentActions } from './pr-comment-ctx';
  import { EMPTY_CHECKS, getCachedPrChecks, setCachedPrChecks } from './prChecksCache';
  import { createCommentOps } from './pr-comment-ops';
  import { withdrawMyReview } from './pr-review-ops';
  import ReviewPanel from './ReviewPanel.svelte';
  import PrMergeModal from './PrMergeModal.svelte';
  import PrRequestChanges from './PrRequestChanges.svelte';
  import { checkoutPrBranch } from './pr-checkout-run';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { invalidatePr, prCommitsCache, prDetailCache, prKey } from './pr-cache';
  import PrTimelineView from './PrTimelineView.svelte';
  import PrSideColumn from './PrSideColumn.svelte';
  import PrDetailHeader from './PrDetailHeader.svelte';
  import PrHeadPill from './PrHeadPill.svelte';
  import { headMoved, headMovedLabel, newCommitCount, resolveViewedRevision, type ViewedDiffRevision } from './pr-head-follow'; import { approveConfirmText, extractPrRevisionMeta, findTargetBranchSha } from './pr-merge-gate'; import { extractDiffRevisionMeta, wrapDiffFileLoaderWithRevisionCheck } from './prLargeDiffLoader';
  import { pickLabel, pickTarget, pinQuery, rememberReviewedHead, reviewedHead, sinceReviewItems, sinceReviewPick } from './pr-since-review';
  import { withComment } from './pr-comments';
  import { handleEditKeydown, isCompactPrHeaderTab, prCloseLabels, type PrTabId } from './gitUiHelpers';
  import { createPrAiOverlay } from './prAiOverlay.svelte'; import { aiReviewTabIndicator } from './diffAiOverlay';
  import { PENDING_CHECKS_POLL_MS, isChecksPayloadForHead, isStaleChecksResponse, shouldPollChecks, type PrChecksRespWithMeta } from './prChecksState'; import { NEXT_LABEL, prStatusLine, reviewPlacement } from './prStatus';
  import { resolveRecordedPushTimestamp, resolveUnansweredQuestionNavigation, type ObservedPushEvent, type UnansweredQuestionNavTarget } from './prReviewSignals';
  type PrTabDraft = { editMode: boolean; editTitle: string; editDesc: string; newComment: string; showRequestChanges: boolean; requestChangesBody: string };
  interface Props {
    repoId: string; number: number; onloaded?: (pr: PrSummary) => void; onview?: (tab: PrTabId) => void;
    lead?: Snippet; ondetails?: (card: Snippet | null) => void;
    initialDraft?: PrTabDraft | null; ondraft?: (draft: PrTabDraft | null) => void;
  }
  let { repoId, number, onloaded, onview, lead, ondetails, initialDraft = null, ondraft }: Props = $props();
  $effect(() => (ondetails?.(sideCard), () => ondetails?.(null)));
  let disposed = false;
  const TABS: { id: PrTabId; label: string }[] = [
    { id: 'summary', label: 'Conversation' }, { id: 'timeline', label: 'Commits' },
    { id: 'code', label: 'Files' }, { id: 'review', label: 'AI review' },
  ];
  const tabKey = (): string => `otto_pr_tab_${repoId}_${number}`;
  function savedTab(): PrTabId {
    try {
      const s = localStorage.getItem(tabKey());
      if (s === 'files' || s === 'commits') return 'code';
      return TABS.some((t) => t.id === s) ? (s as PrTabId) : 'summary';
    } catch { return 'summary'; }
  }
  let activeTab: PrTabId = $state(untrack(savedTab));
  $effect(() => onview?.(activeTab));
  let compactInfoOpen = $state(false);
  function selectTab(t: PrTabId): void {
    activeTab = t; compactInfoOpen = false;
    if (t === 'code') diffAutoFollowed = false;
    try { localStorage.setItem(tabKey(), t); } catch { /* not persisted */ }
    // A short screen (a phone in landscape) is filled by the PR header: bring the code into view.
    if (t === 'code' && viewport.isShort) requestAnimationFrame(() => document.querySelector('.prd-code:not([hidden])')?.scrollIntoView({ block: 'start' }));
  }
  $effect(() => prFilesBridge.onReveal(prFilesKey(repoId, number), () => selectTab('code'))); // the workspace Files panel
  $effect(() => onPrWhitespaceChange(() => void loadDiff(repoId, number))); // the Code tab's "Hide whitespace"

  // Server payloads are replaced wholesale: `$state.raw` (no deep proxy over
  // a 100k-line diff).
  let pr = $state.raw<PrDetail | null>(null);
  let diff = $state.raw<DiffResp | null>(null);
  let commits = $state.raw<PrCommit[] | null>(null);
  let checks = $state.raw<PrChecksResp | null>(null);
  const previewUrls = $derived(detectPreviewUrls(checks));
  function openPreview(e: MouseEvent): void {
    if (previewUrls.length === 1) {
      const route = buildBrowserRoute(previewUrls[0].url, 'live');
      if (route) router.go(route);
      return;
    }
    ctxMenu.show(e, previewUrls.map((p) => {
      let hint = p.url; try { hint = new URL(p.url).hostname; } catch { /* malformed preview URL */ }
      return { label: p.name, hint, icon: 'globe', action: () => { const route = buildBrowserRoute(p.url, 'live'); if (route) router.go(route); } };
    }));
  }
  const expectedDiffRev = () => ({ headSha: diffHead || pr?.head_sha || '', baseSha: diffBaseSha });
  const loadPrFile = $derived(wrapDiffFileLoaderWithRevisionCheck(prDiffFileLoader(repoId, number, expectedDiffRev), expectedDiffRev));
  let diffAbort: AbortController | null = null, prAbort: AbortController | null = null, commitsAbort: AbortController | null = null;
  onDestroy(() => { disposed = true; diffAbort?.abort(); prAbort?.abort(); commitsAbort?.abort(); });
  let loading = $state(true), prError = $state<string | null>(null), diffLoading = $state(false), diffError = $state<string | null>(null), commitsError = $state<string | null>(null);
  let diffHead = $state(''), diffBaseSha = $state<string | null>(null), diffAutoFollowed = $state(false), diffAsked = '';
  let patchEvidenceHead = $state(''), patchEvidenceRendered = $state(false);
  let observedPushEvents = $state.raw<ObservedPushEvent[]>([]);
  const lastObservedPushAt = $derived(resolveRecordedPushTimestamp(observedPushEvents)); // OT-14.15: recorded push only
  let jumpThreadRequest = $state.raw<{ threadId: string; seq: number } | null>(null);
  let jumpThreadSeq = 0;
  let gitAccounts = $state.raw<GitAccount[]>([]);
  $effect(() => { void api.bg.get<GitAccount[]>('/git/accounts').then((list) => { if (!disposed && Array.isArray(list)) gitAccounts = list; }, () => {}); });
  const prRepo = $derived(git.allRepos.find((r) => r.id === repoId) ?? git.repos.find((r) => r.id === repoId) ?? null);
  const gitlabApiBaseUrl = $derived(prRepo?.git_account_id ? (gitAccounts.find((a) => a.id === prRepo.git_account_id)?.api_base_url ?? null) : null);
  let viewedRev = $state<ViewedDiffRevision>({ headSha: '', baseSha: null });
  $effect(() => {
    const hasEvidenceForHead = patchEvidenceRendered && ((patchEvidenceHead === '' && diffHead === '') || (patchEvidenceHead !== '' && patchEvidenceHead === diffHead));
    viewedRev = resolveViewedRevision(untrack(() => viewedRev), {
      filesVisible: activeTab === 'code' && !commitSha, diffLoaded: !!diff && !diffLoading && !diffError,
      diffHead, diffBaseSha, autoFollowed: diffAutoFollowed, patchRendered: hasEvidenceForHead,
    });
  });
  publishPrFiles(() => {
    const err = commitSha ? commitError : diffError, busyLoad = commitSha ? commitLoading : diffLoading;
    if ((commitSha ? commitDiff : diff) || (!err && !busyLoad)) return null;
    return {
      key: prFilesKey(repoId, number), files: [], viewed: new Set(), commentCounts: new Map(), current: null,
      loading: busyLoad, error: err, onretry: () => void (commitSha ? pickCommit(commitSha) : loadDiff(repoId, number)),
      jump: async () => {}, toggleViewed: () => {},
    };
  });

  let editMode = $state(untrack(() => initialDraft?.editMode ?? false));
  let editTitle = $state(untrack(() => initialDraft?.editTitle ?? ''));
  let editDesc = $state(untrack(() => initialDraft?.editDesc ?? ''));
  let busy = $state('');
  let newComment = $state(untrack(() => initialDraft?.newComment ?? ''));
  let mergeOpen = $state(false);
  let mergeStrategy = $state<MergeStrategy | undefined>(undefined);
  let showRequestChanges = $state(untrack(() => initialDraft?.showRequestChanges ?? false));
  let requestChangesBody = $state(untrack(() => initialDraft?.requestChangesBody ?? ''));
  const hasUnsavedDraft = (): boolean => (editMode && (!pr || editTitle !== pr.title || editDesc !== pr.description_md)) || newComment.trim() !== '' || requestChangesBody.trim() !== '';
  $effect(() => guardUnsaved(hasUnsavedDraft, { what: `pull request #${number}` }));
  // untrack: the host's setDraft reads its own draft map; tracking it looped the effect.
  $effect(() => { const d = hasUnsavedDraft() ? { editMode, editTitle, editDesc, newComment, showRequestChanges, requestChangesBody } : null; untrack(() => ondraft?.(d)); });

  const inlineComments = $derived.by(() => (pr?.comments ?? []).filter((c) => c.path !== null));
  const generalComments = $derived.by(() => (pr?.comments ?? []).filter((c) => c.path === null));
  const diffPathsSet = $derived(diff ? new Set(diff.files.map((f) => f.path)) : null);
  const jumpToCode = (path?: string | null, line?: number | null, side?: 'old' | 'new' | null): void => {
    if (path && commitSha) { commitSha = null; commitDiff = null; commitError = null; } // OT-14.14
    if (path) void prFilesBridge.open(prFilesKey(repoId, number), path, line, side);
    else selectTab('code');
  };
  const jumpToThread = (target: UnansweredQuestionNavTarget): void => {
    const decision = resolveUnansweredQuestionNavigation(target, { inlineComments, diffPaths: diffPathsSet, activeCommitSha: commitSha });
    if (decision.clearCommitFilter) { commitSha = null; commitDiff = null; commitError = null; }
    if (decision.kind === 'jump_file') { void prFilesBridge.open(prFilesKey(repoId, number), decision.path, decision.line, decision.side); return; }
    selectTab('summary');
    jumpThreadRequest = { threadId: decision.threadId, seq: ++jumpThreadSeq };
  };

  // ── Loading ──────────────────────────────────────────────────────────────
  const reviewReconciler = createReviewReconciler();
  onDestroy(() => reviewReconciler.clear());
  let diffFor = '';
  let commitsFor = '';
  /** 403/404/410 (direct or wrapped inside a 502 upstream error) mean access was revoked or the PR is gone. */
  function isPrUnavailableError(e: unknown): boolean {
    if (!e || typeof e !== 'object' || typeof (e as { status?: unknown }).status !== 'number') return false;
    const status = (e as { status: number }).status;
    if (status === 403 || status === 404 || status === 410) return true;
    const msg = typeof (e as { message?: unknown }).message === 'string' ? (e as { message: string }).message : '';
    return status === 502 && /^(?:upstream:\s*)?(?:[a-z][a-z0-9_-]*\s+(?:403|404|410)\b|(?:http|status)\s+(?:403|404|410)\b|.*?\b(?:returned|status|http|failed\s*\()\s*(?:403|404|410)\b)/i.test(msg);
  }
  function resetPrSubstate(): void {
    diffAbort?.abort(); commitsAbort?.abort(); checksSeq++;
    diffFor = ''; commitsFor = ''; diff = null; diffHead = ''; diffBaseSha = null; diffAutoFollowed = false; patchEvidenceHead = ''; patchEvidenceRendered = false; observedPushEvents = []; viewedRev = { headSha: '', baseSha: null }; diffAsked = ''; diffLoading = false; diffError = null;
    commits = null; commitsError = null; checks = null; checksForKey = ''; checksLoading = false; checksError = null;
    pending = null; headNote = null; commitSha = null; commitDiff = null; commitError = null; commitLoading = false; compactInfoOpen = false;
  }
  function clearStalePrState(rid: string, num: number): void {
    invalidatePr(rid, num); resetPrSubstate(); pr = null; editMode = false; mergeOpen = false; showRequestChanges = false;
  }
  $effect(() => {
    const rid = repoId; const num = number;
    untrack(() => {
      reviewReconciler.resetFor(rid, num); resetPrSubstate(); prError = null;
      const key = prKey(rid, num);
      const hit = prDetailCache.get(key);
      const validHit = hit && hit.value.number === num ? hit : undefined;
      pr = validHit ? validHit.value : null;
      const ch = prCommitsCache.get(key);
      if (ch?.fresh) { commits = ch.value; commitsFor = key; }
      if (validHit?.fresh) { loading = false; notePrHead(rid, num, validHit.value.head_sha ?? ''); onloaded?.(forRow(validHit.value)); }
      else void load(rid, num, !!validHit);
    });
  });
  // Defer diff fetches until Code tab; load commits on Summary, Timeline, and Code
  // so PR insights and wait-time signals never stall on a cold Conversation tab (OT-14.25).
  $effect(() => {
    const rid = repoId; const num = number; const tab = activeTab; const key = prKey(rid, num);
    if (tab === 'code' && diffFor !== key) { diffFor = key; untrack(() => void loadDiff(rid, num)); }
    if ((tab === 'summary' || tab === 'timeline' || tab === 'code') && commitsFor !== key) { commitsFor = key; untrack(() => void loadCommits(rid, num)); }
  });

  async function load(rid: string, num: number, quiet = false, fresh = false, autoFollow = false): Promise<boolean> {
    prAbort?.abort(); const ctl = new AbortController(); prAbort = ctl;
    if (!quiet) loading = true;
    try {
      const raw = await api.get<PrDetail>(`/repos/${encodeURIComponent(rid)}/prs/${num}${fresh ? '?fresh=true' : ''}`, ctl.signal);
      if (disposed || ctl.signal.aborted || rid !== repoId || num !== number) return false;
      if (raw.number != null && raw.number !== num) { clearStalePrState(rid, num); prError = `Received pull request #${raw.number} instead of #${num}.`; return false; }
      const next = reviewReconciler.reconcile(rid, num, raw, isMe, myName, () => {
        if (!disposed && rid === repoId && num === number) { invalidatePr(rid, num); void load(rid, num, true, true); }
      });
      prDetailCache.set(prKey(rid, num), next); pr = next; prError = null; pending = null; onloaded?.(forRow(next));
      const head = next.head_sha ?? ''; const shown = diff ? diffHead : diffAsked;
      if (head && shown && shown !== head) await loadDiff(rid, num, autoFollow);
      else { notePrHead(rid, num, head); if (head && diff && !diffHead) diffHead = head; }
      return true;
    } catch (e) {
      if (isAbortError(e) || ctl.signal.aborted) return false;
      if (!disposed && rid === repoId && num === number) { if (isPrUnavailableError(e)) clearStalePrState(rid, num); prError = loadErrorText(e); }
      return false;
    } finally { if (!disposed && prAbort === ctl) { loading = false; prAbort = null; } }
  }

  async function loadDiff(rid: string, num: number, autoFollow = false): Promise<boolean> {
    diffAbort?.abort(); const ctl = new AbortController(); diffAbort = ctl; diffLoading = true;
    const asked = (diffAsked = pr?.head_sha ?? '');
    try {
      const next = await prDiffSummary(rid, num, ctl.signal, asked || undefined, prIgnoreWhitespace());
      if (disposed || ctl.signal.aborted || rid !== repoId || num !== number) return false;
      const loadedHead = asked || prDiffHead(rid, num);
      const knownBase = extractDiffRevisionMeta(next).baseSha ?? extractPrRevisionMeta(pr as unknown as Record<string, unknown>).baseSha;
      diffAutoFollowed = autoFollow; diff = next; diffHead = loadedHead; diffBaseSha = knownBase; diffError = null;
      if (!knownBase && pr?.target_branch) {
        const targetBranch = pr.target_branch;
        void api.bg.get<CommitInfo[]>(`/repos/${encodeURIComponent(rid)}/log?all=true&limit=250`).then((log) => {
          const tip = findTargetBranchSha(log, targetBranch);
          if (!disposed && tip && rid === repoId && num === number && diffHead === loadedHead && !diffBaseSha) diffBaseSha = tip;
        }, () => {});
      }
      return true;
    } catch (e) {
      if (isAbortError(e) || ctl.signal.aborted) return false;
      if (!disposed && rid === repoId && num === number) diffError = loadErrorText(e);
      return false;
    } finally { if (!disposed && diffAbort === ctl) { diffLoading = false; diffAbort = null; } }
  }

  async function loadCommits(rid: string, num: number): Promise<void> {
    commitsAbort?.abort(); const ctl = new AbortController(); commitsAbort = ctl;
    try {
      const next = await api.get<PrCommit[]>(`/repos/${encodeURIComponent(rid)}/prs/${num}/commits`, ctl.signal);
      if (disposed || ctl.signal.aborted || rid !== repoId || num !== number) return;
      prCommitsCache.set(prKey(rid, num), next);
      commits = next; commitsError = null;
    } catch (e) {
      if (isAbortError(e) || ctl.signal.aborted) return;
      if (!disposed && rid === repoId && num === number) commitsError = loadErrorText(e);
    } finally { if (commitsAbort === ctl) commitsAbort = null; }
  }

  let checksForKey = '', checksLoading = $state(false), checksError = $state<string | null>(null), checksSeq = 0;
  const forRow = (p: PrDetail): PrDetail => ({ ...p, ci_status: (checksForKey === `${repoId}#${p.number}@${p.head_sha ?? ''}` ? checks?.ci.state : null) ?? p.ci_status ?? null });
  async function loadChecks(rid: string, num: number, fresh = false, quiet = false, signal?: AbortSignal): Promise<boolean> {
    const head = pr?.head_sha ?? '', key = `${rid}#${num}@${head}`, hit = !fresh ? getCachedPrChecks(key) : null;
    const seq = ++checksSeq; if (!quiet) checksError = null;
    if (hit || (!fresh && pr?.ci_status === 'none')) { checks = hit ?? EMPTY_CHECKS; checksLoading = false; if (pr) onloaded?.(forRow(pr)); return true; }
    if (!quiet) { checksLoading = true; checks = null; }
    try {
      const c = await api.bg.get<PrChecksRespWithMeta>(`/repos/${encodeURIComponent(rid)}/prs/${num}/checks${fresh ? '?fresh=true' : ''}`, signal);
      if (disposed || signal?.aborted || seq !== checksSeq || rid !== repoId || num !== number || (pr?.head_sha ?? '') !== head) return true;
      // OT-14.18: Validate the authoritative head SHA returned by the checks
      // response BEFORE caching under `head`. If a remote push (B) arrived while
      // local PR detail still shows A, discard B's checks for A and refresh PR detail.
      if (typeof isChecksPayloadForHead === 'function' && !isChecksPayloadForHead(c, head)) {
        if (c.head_sha && pr) {
          observedPushEvents = [...observedPushEvents, { at: new Date().toISOString(), headSha: c.head_sha, actor: pr.author, source: 'poll_observed' }];
        }
        if (typeof followHead === 'function') void followHead(rid, num);
        return true;
      }
      setCachedPrChecks(key, c);
      checks = c;
      checksError = null;
      // Refresh same-head merge requirements (e.g. Bitbucket `builds` rule) without navigation (OT-14.18).
      if (pr && Array.isArray(c.merge_checks) && c.merge_checks.length > 0) {
        const updatedPr = { ...pr, merge_checks: c.merge_checks };
        pr = updatedPr;
        prDetailCache.set(prKey(rid, num), updatedPr);
      }
      if (pr) onloaded?.(forRow(pr));
      return true;
    } catch (e) {
      if (signal?.aborted) return true;
      if (!disposed && seq === checksSeq && rid === repoId && num === number && (pr?.head_sha ?? '') === head && !quiet) checksError = loadErrorText(e);
      return false;
    } finally { if (!disposed && seq === checksSeq && !quiet) checksLoading = false; }
  }
  $effect(() => {
    if (!pr) return;
    const key = `${repoId}#${number}@${pr.head_sha ?? ''}`;
    if (checksForKey === key) return;
    checksForKey = key;
    const rid = repoId, num = number; untrack(() => void loadChecks(rid, num));
  });
  const checksPolling = $derived(shouldPollChecks(pr, checks));
  $effect(() => {
    if (!checksPolling || !pr) return;
    const rid = repoId, num = number, head = pr.head_sha ?? '';
    const poller = pollWhileVisible(async (signal) => {
      if (disposed || isStaleChecksResponse({ repoId: rid, number: num, headSha: head }, { repoId, number, headSha: pr?.head_sha })) return;
      return loadChecks(rid, num, true, true, signal);
    }, { ms: PENDING_CHECKS_POLL_MS, immediate: false });
    const stopSync = syncPollerWithPageActive(poller, isPageActive); return () => { stopSync(); poller.stop(); };
  });

  const POLL_MS = 2 * 60_000;
  /** A fresher copy of the PR than the one on screen (head or activity moved). */
  let pending = $state.raw<PrDetail | null>(null);
  /** Said once the files followed a push (pr-head-follow.ts). */
  let headNote = $state<string | null>(null);
  $effect(() => {
    const rid = repoId; const num = number;
    const poller = pollWhileVisible(async (signal) => {
      if (disposed || !pr) return;
      prDetailCache.delete(prKey(rid, num));
      try {
        const raw = await api.get<PrDetail>(`/repos/${encodeURIComponent(rid)}/prs/${num}`, signal);
        if (disposed || signal.aborted || rid !== repoId || num !== number || !pr) return;
        if (raw.number != null && raw.number !== num) { clearStalePrState(rid, num); prError = `Received pull request #${raw.number} instead of #${num}.`; return false; }
        const { detail: next, ownReviewSettled } = reviewReconciler.reconcileWithMeta(rid, num, raw, isMe, myName);
        prDetailCache.set(prKey(rid, num), next);
        onloaded?.(forRow(next));
        if (headMoved(pr.head_sha, next.head_sha)) {
          observedPushEvents = [...observedPushEvents, { at: new Date().toISOString(), headSha: next.head_sha ?? null, actor: next.author, source: 'poll_observed' }];
          return void followHead(rid, num);
        }
        if (ownReviewSettled && next.state === pr.state && next.comments.length === pr.comments.length) { pr = next; pending = null; return; }
        const moved = next.updated_at !== pr.updated_at || next.state !== pr.state || next.comments.length !== pr.comments.length;
        pending = moved ? next : null;
      } catch (e) {
        if (isAbortError(e) || signal.aborted) return;
        if (!disposed && rid === repoId && num === number && isPrUnavailableError(e)) { clearStalePrState(rid, num); prError = loadErrorText(e); }
        return false;
      }
    }, { ms: POLL_MS });
    const stopSync = syncPollerWithPageActive(poller, isPageActive); return () => { stopSync(); poller.stop(); };
  });
  async function applyPending(autoFollow = false): Promise<boolean> {
    pending = null; headNote = null; invalidatePr(repoId, number); commits = null;
    const [ok] = await Promise.all([load(repoId, number, false, true, autoFollow), loadCommits(repoId, number)]);
    return ok;
  }
  async function followHead(rid: string, num: number): Promise<void> {
    const before = commits;
    const ok = await applyPending(true);
    if (!ok || disposed || rid !== repoId || num !== number) return;
    if (!diff || (!diffError && diffHead && pr?.head_sha && diffHead === pr.head_sha)) {
      headNote = headMovedLabel(newCommitCount(before, commits));
    }
  }
  function refreshAll(): void {
    checks = null; checksError = null;
    void applyPending(); // drops the cached detail + commits too
    void loadChecks(repoId, number, true);
    toasts.info('Refreshing', `PR #${number}`);
  }

  // ── Labels / provider wording ────────────────────────────────────────────
  const PROVIDER_LABEL: Record<string, string> = { github: 'GitHub', bitbucket: 'Bitbucket', gitlab: 'GitLab' };
  const providerName = $derived(prRepo?.provider ? (PROVIDER_LABEL[prRepo.provider] ?? prRepo.provider) : 'the provider');
  const repoLabel = $derived(prRepo?.name ?? 'this repository');
  /** "owner/repo" from the remote URL (falls back to the local name). */
  const repoSlug = $derived.by(() => {
    const u = prRepo?.remote_url ?? '';
    const m = u.match(/[:/]([^/:]+\/[^/]+?)(?:\.git)?\/?$/);
    return m?.[1] ?? repoLabel;
  });
  rightPanel.inspect('git', () => ({ kind: 'pr', repo: repoSlug, number, pr: pr && pr.number === number ? pr : null }));
  const closeCopy = $derived(prCloseLabels(prRepo?.provider));
  const compactHead = $derived(!editMode && isCompactPrHeaderTab(activeTab));
  // The phone shell already names the PR. Keep Review and its files visible
  // together, with checks and merging available from the same overflow menu.
  const phoneFiles = $derived(compactHead && activeTab === 'code' && viewport.navDrawer);
  const declineWhat = $derived(
    prRepo?.provider === 'bitbucket'
      ? `Bitbucket declines the PR: it is closed without merging and can’t be reopened.`
      : `${providerName === 'the provider' ? 'The provider' : providerName} closes the PR without merging. It can be reopened there.`,
  );
  const checkoutCmd = $derived(pr ? `git fetch origin ${pr.source_branch} && git checkout ${pr.source_branch}` : '');

  // ── Writes (each one confirms where / what / who first) ──────────────────
  const onEditKey = (e: KeyboardEvent): void => handleEditKeydown(e, {
    busy: busy === 'edit', canSave: editTitle.trim() !== '', onCancel: () => (editMode = false), onSave: () => void saveEdit(),
  });

  function startEdit(): void {
    if (!pr) return;
    editTitle = pr.title;
    editDesc = pr.description_md;
    editMode = true;
    selectTab('summary');
  }

  async function saveEdit(): Promise<void> {
    if (busy !== '') return;
    const ok = await confirmOutward({
      verb: 'Update PR',
      title: `Update PR #${number} on ${providerName}?`,
      where: `${repoLabel} · PR #${number}`,
      what: `Title: ${editTitle.trim() || '(empty)'}${editDesc !== pr?.description_md ? '\nThe description is replaced with your text.' : ''}`,
      who: `${pr?.author ? `${pr.author} (the author)` : 'The author'} and the PR’s reviewers see the change.`,
    });
    if (!ok || disposed || busy !== '') return;
    busy = 'edit';
    try {
      invalidatePr(repoId, number);
      await api.patch(`/repos/${encodeURIComponent(repoId)}/prs/${number}`, { title: editTitle, description: editDesc });
      if (disposed) return;
      editMode = false;
      await load(repoId, number);
      toasts.success('Pull request updated');
    } catch (e) {
      toastError('Couldn’t update the PR', e);
    } finally {
      if (!disposed) busy = '';
    }
  }

  async function postComment(
    body: string,
    path?: string,
    line?: number,
    inReplyTo?: string,
    anchor?: { side: 'old' | 'new'; oldLine: number | null; oldPath?: string | null },
  ): Promise<void> {
    const rid = repoId;
    const num = number;
    const req: NewPrCommentReq = { body, path: path ?? null, line: line ?? null, in_reply_to: inReplyTo ?? null };
    if (path && line != null) {
      req.side = anchor?.side ?? 'new';
      req.old_line = anchor?.oldLine ?? null;
      if (anchor?.oldPath) req.old_path = anchor.oldPath;
      if (diffHead) req.commit_id = diffHead;
    }
    invalidatePr(rid, num);
    const posted = await api.post<PrComment>(`/repos/${encodeURIComponent(rid)}/prs/${num}/comments`, req);
    rememberReviewedHead(rid, num, diffHead); // "Changes since your review" starts here
    if (disposed || rid !== repoId || num !== number) return;
    if (pr && typeof posted?.id === 'string' && posted.id !== '') {
      pr = { ...pr, comments: withComment(pr.comments, { ...posted, replies: posted.replies ?? [] }, inReplyTo) };
    }
    void load(rid, num, true);
  }

  async function resolveThread(threadId: string, resolved: boolean): Promise<void> {
    try {
      invalidatePr(repoId, number);
      await api.post(`/repos/${encodeURIComponent(repoId)}/prs/${number}/comments/${encodeURIComponent(threadId)}/resolve`, { resolved });
      if (disposed) return;
      toasts.success(resolved ? 'Thread resolved' : 'Thread reopened');
      await load(repoId, number, true);
    } catch (e) {
      toastError(resolved ? 'Couldn’t resolve the thread' : 'Couldn’t reopen the thread', e);
    }
  }

  async function addGeneralComment(): Promise<void> {
    if (busy !== '' || newComment.trim() === '') return;
    busy = 'comment';
    try {
      await postComment(newComment.trim());
      if (!disposed) newComment = '';
    } catch (e) {
      toastError('Couldn’t post the comment', e);
    } finally {
      if (!disposed) busy = '';
    }
  }

  // ── Your review: shown in the header, patched the moment a write lands ──
  myGitHandles.load();
  const isMe = (name: string): boolean => myGitHandles.isMe(name);
  const myName = $derived(myGitHandles.displayName ?? 'You');
  const mine = $derived(pr ? myReview(pr, isMe) : null);
  const status = $derived(pr ? prStatusLine(pr, checks, mine) : null); // the status line + its primary (prStatus.ts)
  const reviewAt = $derived(pr && status ? reviewPlacement(pr, status, mine) : 'none');
  function runNext(): void {
    if (status?.next === 'fix-checks') openExternal(status.failingUrl ?? pr?.url);
    else if (status?.next === 'merge') openMerge();
  }
  let prdEl = $state<HTMLDivElement | null>(null);
  /** Review ▾ → Comment: the conversation's composer. */
  const startComment = (): void => { selectTab('summary'); requestAnimationFrame(() => prdEl?.querySelector<HTMLTextAreaElement>('textarea[aria-label="New comment"]')?.focus()); };
  function patchNow(next: PrDetail): void {
    pr = next;
    prDetailCache.set(prKey(repoId, number), next);
    onloaded?.(forRow(next));
  }
  // A sheet over whatever tab you're on (it used to jump to Summary).
  const openRequestChanges = (): void => { showRequestChanges = true; };
  function reviewAction(kind: 'approve' | 'decline' | 'changes') {
    const repo = repoId, n = number, head = diffHead || pr?.head_sha;
    const post = intended({ kind, repo, number: n });
    return (send: () => Promise<unknown>) => post(send, () => !disposed && repo === repoId && n === number && head === (diffHead || pr?.head_sha));
  }
  const prWhere = (): string => `${repoLabel} on ${providerName} · PR #${number}${pr ? ` “${pr.title}”` : ''}`;
  const withdraw = (kind: 'approved' | 'changes'): Promise<void> => withdrawMyReview(kind, {
    repoId, number, where: prWhere(), author: pr?.author ?? null, get: () => pr, patch: patchNow, isMe,
    onConfirmed: () => reviewReconciler.note(repoId, number, null), reload: async () => { await load(repoId, number, true, true); },
    setBusy: (b) => { if (disposed || (b !== '' && busy !== '')) return false; busy = b; return true; },
  });
  // Edit / delete / react on comments, for every CommentThread below (pr-comment-ctx).
  providePrCommentActions(createCommentOps({
    repoId: () => repoId, number: () => number, get: () => pr, set: patchNow, where: prWhere,
    postTarget: () => `PR #${number} on ${repoLabel}`,
    reload: async () => { await load(repoId, number, true, true); }, alive: (rid, num) => !disposed && rid === repoId && num === number,
  }));
  const aiOverlay = createPrAiOverlay({ repoId: () => repoId, prNumber: () => number, where: prWhere, onPosted: () => { invalidatePr(repoId, number); void load(repoId, number, true, true); } });
  const aiTab = $derived(aiReviewTabIndicator(aiOverlay.status, aiOverlay.data.comments, aiOverlay.data.findings, aiOverlay.data.triage));

  async function action(kind: 'approve' | 'decline'): Promise<void> {
    const post = reviewAction(kind);
    const approve = kind === 'approve';
    const ok = await confirmOutward({
      verb: approve ? 'Approve PR' : closeCopy.verb,
      title: approve ? `Approve PR #${number}?` : closeCopy.title(number),
      where: `${repoLabel} on ${providerName} · PR #${number}${pr ? ` “${pr.title}”` : ''}`,
      what: approve ? approveConfirmText(pr?.head_sha ?? null, viewedRev.headSha || null) : declineWhat,
      who: `${pr?.author ? `${pr.author} (the author)` : 'The author'} and the PR’s reviewers are notified.`,
      danger: !approve,
    });
    if (!ok || disposed || busy !== '') return;
    busy = kind;
    try {
      invalidatePr(repoId, number);
      await post(() => api.post(`/repos/${encodeURIComponent(repoId)}/prs/${number}/${kind}${approve ? pinQuery(viewedRev.headSha || pr?.head_sha) : ''}`));
      if (approve) { rememberReviewedHead(repoId, number, viewedRev.headSha || pr?.head_sha || ''); reviewReconciler.note(repoId, number, 'approved'); }
      if (disposed) return;
      toasts.success(`PR ${approve ? 'approved' : closeCopy.toastDone}`, `#${number}`);
      if (pr) patchNow(approve ? withMyReview(pr, 'approved', isMe, myName) : { ...pr, state: 'declined' });
      await load(repoId, number, true, true);
    } catch (e) {
      reportAction(e, approve ? 'Couldn’t approve the PR' : closeCopy.toastFail);
    } finally {
      if (!disposed) busy = '';
    }
  }

  async function requestChanges(): Promise<void> {
    if (busy !== '') return;
    const post = reviewAction('changes');
    showRequestChanges = false; // one dialog at a time; the draft stays bound
    const ok = await confirmOutward({
      verb: 'Request changes',
      title: `Request changes on PR #${number}?`,
      where: `${repoLabel} · PR #${number}${pr ? ` “${pr.title}”` : ''}`,
      what: requestChangesBody.trim() || 'A “changes requested” review with no message.',
      who: `${pr?.author ? `${pr.author} (the author)` : 'The author'} and the PR’s reviewers are notified.`,
    });
    if (!ok || disposed || busy !== '') return void (showRequestChanges = !disposed);
    busy = 'request-changes';
    try {
      invalidatePr(repoId, number);
      await post(() => api.post(`/repos/${encodeURIComponent(repoId)}/prs/${number}/request-changes`, { body: requestChangesBody.trim() || null }));
      rememberReviewedHead(repoId, number, diffHead || pr?.head_sha || ''); reviewReconciler.note(repoId, number, 'changes');
      if (disposed) return;
      toasts.success('Changes requested', `PR #${number}`);
      showRequestChanges = false;
      requestChangesBody = '';
      if (pr) patchNow(withMyReview(pr, 'changes', isMe, myName));
      await load(repoId, number, true, true);
    } catch (e) {
      reportAction(e, 'Couldn’t request changes');
      if (!disposed) showRequestChanges = true;
    } finally {
      if (!disposed) busy = '';
    }
  }

  function openMerge(strategy?: MergeStrategy): void { mergeStrategy = strategy; mergeOpen = true; }

  // ── Local: check out the branch (fetch, switch with edits stashed, verify) ─
  async function checkoutBranch(): Promise<void> {
    if (!pr || busy !== '') return;
    const branch = pr.source_branch;
    busy = 'checkout';
    try {
      await checkoutPrBranch(repoId, branch, () => disposed); // warns + offers Pull when the tip is stale
    } catch (e) {
      toastError(`Couldn’t check out ${branch}`, e);
    } finally {
      if (!disposed) busy = '';
    }
  }

  // ── The PR's agent thread: opens beside the PR (PrAgentPanel), never a new page ─
  const openAgent = (kind: PrAgentKind): void => prAgentBridge.ask(repoId, number, { kind });

  function moreMenu(e: MouseEvent): void {
    if (!pr) return;
    const open = pr.state === 'open';
    const links: MenuItem[] = [{ label: `Open on ${providerName}`, icon: 'external', action: () => openExternal(pr?.url) }];
    if (previewUrls.length) links.push({ label: 'Preview in Browser', icon: 'globe', action: () => openPreview(e) });
    if (phoneFiles && status?.next === 'fix-checks') links.unshift({ label: NEXT_LABEL['fix-checks'], icon: 'external', disabled: busy !== '', action: runNext });
    const items: MenuItem[] = [
      { label: 'Refresh', icon: 'refresh', action: refreshAll },
      { separator: true },
      { label: 'Ask a question', icon: 'comment', hint: prAgentBridge.hint(repoId, number), action: () => openAgent('ask') },
      { label: 'Explain this PR', icon: 'sparkle', hint: 'agent', action: () => openAgent('explain') },
      { label: 'Fix findings with the agent…', icon: 'zap', hint: 'agent', disabled: !open, action: () => openAgent('fix') },
      { label: 'Tell the author on Slack…', icon: 'send', action: () => pr && openReviewDoneSlack(pr, repoSlug) },
      { separator: true },
      // One Merge: the dialog picks the strategy (last used in this repo);
      // Edit sits beside the title; the copies share one flyout (G-375).
      { label: 'Merge', icon: 'merge', disabled: !open, hint: open ? (status?.blocked ?? undefined) : undefined, title: status?.blocked ?? undefined, action: () => openMerge() },
      { separator: true },
      { label: 'Copy', icon: 'copy', children: [
        { label: 'Checkout command', icon: 'copy', action: () => void copyWithToast(checkoutCmd, 'Checkout command') },
        { label: 'Branch name', icon: 'copy', action: () => void copyWithToast(pr?.source_branch ?? '', 'Branch name') },
        { label: 'Link', icon: 'link', action: () => void copyWithToast(pr?.url ?? '', 'Link') },
        { label: 'PR number', icon: 'copy', action: () => void copyWithToast(`#${pr?.number}`, 'PR number') },
      ] },
      links.length === 1 ? links[0] : { label: 'Open', icon: 'external', children: links },
    ];
    if (open) {
      items.push({ separator: true }, { label: closeCopy.menu, icon: 'x', danger: true, action: () => void action('decline') });
    }
    ctxMenu.show(e, items);
  }

  // ── Code tab: one commit or all of them ──────────────────────────────────
  let commitSha = $state<string | null>(null);
  let commitDiff = $state.raw<DiffResp | null>(null);
  let commitError = $state<string | null>(null);
  let commitLoading = $state(false), pickSeq = 0;
  const selectedCommit = $derived(commitSha ? (commits ?? []).find((c) => c.sha === commitSha) ?? null : null);
  const commitLoader = $derived(commitSha ? repoDiffFileLoader(repoId, pickTarget(commitSha)) : undefined);
  /** "Changes since your review" (pr-since-review.ts), when you reviewed at an older head. */
  const sincePick = $derived(pr ? sinceReviewPick(reviewedHead(repoId, number), pr.head_sha) : null);

  async function pickCommit(sha: string | null): Promise<void> {
    const seq = ++pickSeq;
    const active = () => !disposed && pickSeq === seq && commitSha === sha;
    commitSha = sha; commitDiff = null; commitError = null; commitLoading = !!sha;
    if (!sha) return;
    const url = `/repos/${encodeURIComponent(repoId)}/diff?target=${encodeURIComponent(pickTarget(sha))}&summary=true`;
    try {
      let d: DiffResp;
      try {
        d = await api.get<DiffResp>(url);
      } catch {
        if (!active()) return;
        await api.post(`/repos/${encodeURIComponent(repoId)}/fetch`); // Not local yet: retry once.
        if (!active()) return;
        d = await api.get<DiffResp>(url);
      }
      if (!active()) return;
      commitDiff = d;
    } catch (e) {
      if (active()) commitError = `${loadErrorText(e)} The commit isn’t in your local clone (a fork’s commit can’t be fetched from origin).`;
    } finally {
      if (active()) commitLoading = false;
    }
  }

  function commitMenu(e: MouseEvent): void {
    const key = prKey(repoId, number);
    if (commits === null && commitsFor !== key) { commitsFor = key; void loadCommits(repoId, number); }
    const items: MenuItem[] = [
      { label: 'All commits', checked: commitSha === null, pinned: true, action: () => void pickCommit(null) },
      ...sinceReviewItems(sincePick, commitSha, (sel) => void pickCommit(sel)),
      { separator: true, pinned: true },
      ...(commits ?? []).map((c) => ({
        label: c.subject,
        hint: c.short_sha,
        checked: commitSha === c.sha,
        title: `${c.short_sha} · ${c.author} · ${rel(c.date)}`,
        action: () => void pickCommit(c.sha),
      })),
    ];
    if (commits === null) items.push({ label: commitsError ? 'Couldn’t load commits' : 'Loading commits…', disabled: true });
    ctxMenu.show(e, items, { filter: (commits?.length ?? 0) > 8, filterPlaceholder: 'Filter commits…' });
  }

</script>

{#snippet commitPicker()}
  <button class="btn small ghost prd-commit-pick" aria-haspopup="menu" onclick={commitMenu}
    title={selectedCommit ? `${selectedCommit.short_sha} · ${selectedCommit.subject}` : 'Show the changes of one commit'}>
    <span class="prd-commit-label">{pickLabel(commitSha, selectedCommit)}</span>
    <Icon name="chevronDown" size={12} />
  </button>
  {#if sincePick && commitSha !== sincePick}
    <button class="btn small ghost" data-testid="pr-since-review" onclick={() => sincePick && void pickCommit(sincePick)} title="Show only what changed after your review">Since your review</button>
  {/if}
{/snippet}

{#snippet sideCard()}
  {#if pr && pr.number === number}
    <PrSideColumn {pr} {checks} {checksLoading} {checksError} {checksPolling} onrefreshchecks={() => void loadChecks(repoId, number, true)} {commits} {providerName} provider={prRepo?.provider ?? null} remoteUrl={prRepo?.remote_url ?? null} {gitlabApiBaseUrl} {diff} diffHead={diffHead || null} {diffBaseSha} explicitLastPushAt={lastObservedPushAt} {observedPushEvents} {repoId} {repoLabel} changedPaths={diff ? diff.files.map((f) => f.path) : []} where={prWhere()} onreviewerschanged={() => { invalidatePr(repoId, number); void load(repoId, number, true); }}
      onjumpfile={jumpToCode} onjumpthread={jumpToThread} ontimeline={() => selectTab('timeline')} onreview={() => selectTab('review')}
      checkingOut={busy === 'checkout'} oncheckout={() => void checkoutBranch()} onpreview={previewUrls.length > 0 ? openPreview : undefined} />
  {/if}
{/snippet}

<div class="prd" bind:this={prdEl} data-pr={number} data-diff-head={diffHead || null}>
  {#if (!pr || pr.number !== number) && (loading || prError)}
    {#if lead}<div class="prd-empty-lead">{@render lead()}</div>{/if}
    <div class="prd-pad"><LoadState what="this pull request" variant="page" rows={5} {loading} error={prError} empty onretry={() => void load(repoId, number, false, true)} /></div>
  {:else if pr && pr.number === number}
    <PrDetailHeader
      {pr} {repoSlug} {providerName} {lead} {compactHead} {phoneFiles} {compactInfoOpen}
      {status} {editMode} bind:editTitle {busy} {onEditKey} {diff}
      tabs={TABS} {activeTab} {aiTab} {selectTab}
      generalCount={generalComments.length} commitCount={commits?.length ?? null}
      {prError} onretry={() => void load(repoId, number, false, true)}
    >
      <PrHeadPill pending={!!pending} {headNote} onapply={() => void applyPending()} ondismiss={() => { headNote = null; if (activeTab === 'code') diffAutoFollowed = false; }} />
      <div class="prd-actions" class:reading={phoneFiles}>
        {#if compactHead && !phoneFiles}
          <button class="btn small ghost" aria-expanded={compactInfoOpen} aria-label="Branches and pull request details" title={compactInfoOpen ? 'Hide PR details' : 'Show PR details, branches and checks'} onclick={() => (compactInfoOpen = !compactInfoOpen)}>
            Branches <Icon name={compactInfoOpen ? 'chevronUp' : 'chevronDown'} size={12} />
          </button>
        {/if}
        <!-- ONE primary that follows state (Open failed check / Review / Merge), at most
             one secondary (Review ▾), the rest in ⋯ (prStatus.ts). -->
        {#if reviewAt !== 'none'}
          <PrReviewButtons primary={reviewAt === 'primary'} review={mine} {busy} onapprove={() => void action('approve')} onrequestchanges={openRequestChanges}
            oncomment={startComment} onwithdraw={(k) => void withdraw(k)} canWithdrawChanges={prRepo?.provider !== 'gitlab'} />
        {/if}
        {#if !phoneFiles && pr.state === 'open' && status && (status.next === 'fix-checks' || status.next === 'merge')}
          <button class="btn small primary" data-testid="pr-primary" data-next={status.next} disabled={busy !== ''} onclick={runNext}
            title={status.next === 'merge' ? 'Merge this pull request (asks first)' : 'Open the failing check'}>
            <Icon name={status.next === 'merge' ? 'merge' : 'external'} size={12} /> {NEXT_LABEL[status.next]}
          </button>
        {/if}
        <button class="btn small ghost icon-only" aria-haspopup="menu" aria-label="More pull request actions" title="More actions" onclick={moreMenu}>
          <Icon name="more" size={14} />
        </button>
      </div>
    </PrDetailHeader>

    <div class="prd-body" class:code={activeTab === 'code'}>
      <!-- Summary stays mounted (hidden) so composer drafts survive a tab switch. -->
      <div class="prd-summary" hidden={activeTab !== 'summary'}>
        <div class="prd-main read-prose">
          <section class="prd-desc card">
            {#if editMode}
              <textarea dir="auto" class="input" rows="10" bind:value={editDesc} aria-label="Pull request description" disabled={busy === 'edit'} onkeydown={onEditKey}></textarea>
              <div class="row prd-compose-foot">
                <span class="hint dim">Updates PR #{number} on {repoLabel} ({providerName}) · ⌘↵ save · Esc cancel</span>
                <button class="btn small" disabled={busy === 'edit'} onclick={() => (editMode = false)}>Cancel</button>
                <button class="btn small primary" disabled={busy === 'edit' || editTitle.trim() === ''} title="Save to {providerName} (⌘↵)" onclick={saveEdit}>{busy === 'edit' ? 'Saving…' : 'Save to ' + providerName}</button>
              </div>
            {:else}
              <button class="btn small ghost edit-btn" aria-label="Edit the title and description" onclick={startEdit} title="Edit the title and description on {providerName}"><Icon name="edit" size={12} /> Edit</button>
              <div class="md-body">{@html renderPrMarkdown(pr.description_md || '_No description._')}</div>
            {/if}
          </section>
          <PrConversation comments={generalComments} {inlineComments} {commits} prAuthor={pr.author} headSha={diffHead || pr.head_sha || null} explicitLastPushAt={lastObservedPushAt} {observedPushEvents} diffPaths={diffPathsSet} {jumpThreadRequest} onjumpfile={jumpToCode} {number} {repoLabel} {providerName} reactionsSupported={pr.reactions_supported}
            bind:draft={newComment} posting={busy === 'comment'} onpost={addGeneralComment} onresolve={resolveThread}
            onreply={(parentId, body) => postComment(body, undefined, undefined, parentId)} />
        </div>
      </div>

      {#if activeTab === 'timeline'}
        <PrTimelineView {pr} {commits} {commitsError} onopencode={(path, line, side) => jumpToCode(path, line, side)} onpickcommit={(sha) => { selectTab('code'); void pickCommit(sha); }} />
      {/if}

      {#if activeTab === 'code' || diff}
        <section class="prd-code" hidden={activeTab !== 'code'}>
          {#if commitSha}
            {#if commitDiff}
              <DiffViewer diff={commitDiff} {repoId} prMode={true} loadFile={commitLoader} toolbarLead={commitPicker}
                stateKey={`${repoId}#${number}@${commitSha}`} viewedStorageKey={prCommitViewedKey(repoId, number, commitSha)} diffHead={commitSha} />
            {:else}
              <div class="prd-code-bar">{@render commitPicker()}</div>
              <LoadState what="this commit’s changes" loading={commitLoading} error={commitError} empty onretry={() => void pickCommit(commitSha)} />
            {/if}
          {:else if diffError || !diff}
            <LoadState what="the diff" loading={diffLoading || !diffError} error={diffError} empty onretry={() => void loadDiff(repoId, number)} />
          {:else}
            <DiffViewer {diff} {repoId} prMode={true} canIgnoreWs comments={inlineComments}
              onAddComment={(path, line, body, anchor) => postComment(body, path, line, undefined, anchor)}
              onReplyComment={(parentId, body) => postComment(body, undefined, undefined, parentId)}
              onResolveComment={resolveThread} loadFile={loadPrFile} toolbarLead={commitPicker}
              stateKey={`${repoId}#${number}`} viewedStorageKey={prFilesKey(repoId, number)} aiOverlay={aiOverlay.data} diffHead={diffHead || pr.head_sha || ''} onReloadDiff={() => void loadDiff(repoId, number)} onPatchEvidence={(h, ok) => { patchEvidenceHead = h; patchEvidenceRendered = ok; }} />
          {/if}
        </section>
      {/if}

      {#if activeTab === 'review'}
        <section class="prd-review"><ReviewPanel repoId={repoId} prNumber={number} /></section>
      {/if}
    </div>
  {/if}
</div>

{#if showRequestChanges && pr && pr.number === number}
  <PrRequestChanges {number} bind:body={requestChangesBody} busy={busy === 'request-changes'} onsubmit={requestChanges} onclose={() => (showRequestChanges = false)}
    hint="Posts to PR #{number} on {repoLabel} · visible to the author and reviewers" />
{/if}

{#if mergeOpen && pr && pr.number === number}
  <PrMergeModal {repoId} {number} {pr} initialStrategy={mergeStrategy} reviewedHead={viewedRev.headSha} reviewedBase={viewedRev.baseSha} provider={prRepo?.provider ?? null}
    onreload={() => { mergeOpen = false; selectTab('code'); refreshAll(); }}
    onclose={() => { mergeOpen = false; activeTab = savedTab(); }}
    onmerged={() => { invalidatePr(repoId, number); mergeOpen = false; void load(repoId, number); }}
    onstale={() => { invalidatePr(repoId, number); void load(repoId, number, true); }} />
{/if}

<style>
  .prd { display: flex; flex-direction: column; height: 100%; min-height: 0; min-width: 0; }
  .prd-empty-lead { display: flex; align-items: center; gap: 8px; padding: 10px 16px 0; }
  .prd-pad { padding: 16px; }
  .prd-actions { display: inline-flex; align-items: center; gap: 6px; flex: none; margin-inline-start: auto; }
  .icon-only { padding-inline: 6px; }
  .prd-body { flex: 1; min-height: 0; overflow-y: auto; padding: 14px 16px 24px; container-type: inline-size; }
  .prd-body.code { padding: 0; display: flex; flex-direction: column; } .prd-code { flex: 1; min-height: 0; display: flex; flex-direction: column; } .prd-code[hidden], .prd-summary[hidden] { display: none; }
  .prd-code-bar { padding: 8px 12px; border-block-end: 1px solid var(--separator); }
  .prd-commit-pick { max-width: 340px; gap: 4px; font-weight: 550; } .prd-commit-label { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .prd-summary { display: grid; grid-template-columns: minmax(0, var(--read-col)); justify-content: center; }
  .prd-main { min-width: 0; display: flex; flex-direction: column; gap: 12px; }
  .prd-desc { position: relative; padding: 12px 16px; } .prd-desc textarea { width: 100%; }
  .edit-btn { float: inline-end; margin-block-start: -4px; margin-inline: 8px -8px; opacity: 0; transition: opacity var(--dur-fast) ease-out; }
  .prd-desc:hover .edit-btn, .prd-desc:focus-within .edit-btn, .edit-btn:focus-visible { opacity: 1; }
  @media (hover: none) { .edit-btn { opacity: 1; } }
  .prd-compose-foot { justify-content: flex-end; align-items: center; flex-wrap: wrap; gap: 8px; margin-top: 8px; }
  .prd-compose-foot .hint { flex: 1 1 220px; min-width: 0; font-size: var(--fs-xs); }

  @media (max-width: 1024px) {
    /* One scroller keeps the diff toolbar sticky without trapping it under
       a fixed PR header on short landscape screens. */
    .prd { overflow-y: auto; overflow-x: hidden; overscroll-behavior: contain; }
    .prd-body, .prd-code { flex: none; min-height: auto; overflow: visible; }
    .prd-code :global(.diff) { overflow-y: visible; }
    .prd-actions { flex-wrap: wrap; flex: 1 1 100%; }
    .prd-actions > button { min-block-size: 44px; }
    .prd-actions .icon-only { min-inline-size: 44px; }
    .prd-actions.reading { flex: 0 1 auto; }
    .prd-actions > button:not(.icon-only) { flex: 0 1 auto; white-space: normal; height: auto; }
    .edit-btn { min-block-size: 44px; }
    .prd-body { padding: 12px; }
    .prd-summary { grid-template-columns: minmax(0, 1fr); }
    .prd-desc textarea { font-size: var(--fs-l); }
    .edit-btn { opacity: 1; }
  }
</style>
