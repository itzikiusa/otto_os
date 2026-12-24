<script lang="ts">
  import { announce } from '../../lib/announce.svelte';
  import { plural } from '../../lib/plural'; import { INT_FMT } from '../../lib/dateFmt';
  import { pullToRefresh } from '../../lib/pullToRefresh';
  // The working tree, shared by Changes, Threads and the Git side panel.
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { onDestroy, tick, untrack } from 'svelte';
  import { toastError } from '../../lib/toastError';
  import { api, isAbortError } from '../../lib/api/client';
  import { gitApi } from '../../lib/api/git';
  import type {
    CommitConfig, CommitInfo, DiffResp, DiscardReq, DraftCommitMessageResp, FileChange, HeadRemotesResp, Hunk, RepoStatusResp, StageHunkReq, StageHunkResp,
  } from '../../lib/api/types';
  import { amendPublishedAt } from './refTracking';
  import { wipDiffUrl, wipFileLoader } from './wip/wipDiffUrl';
  import { toasts } from '../../lib/toast.svelte';
  import { claimCommit } from '../../lib/stores/gitBusy.svelte';
  import { CommitCanceled } from '../../lib/gitCommit';
  import { git } from '../../lib/stores/git.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import WipConflicts from './wip/WipConflicts.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import { lsGet, lsSet } from '../../lib/storage';
  import WipHead from './wip/WipHead.svelte';
  import WipPlainList from './wip/WipPlainList.svelte';
  import WipSection from './wip/WipSection.svelte';
  import WipComposer from './wip/WipComposer.svelte';
  import { wipRowNav } from './wip/wipRowNav';
  import { leavePartOut } from './wip/leavePartOut'; import { wipLineCounts } from './wip/wipLineCounts.svelte';
  import {
    AUTO_COLLAPSE_FILES, PLAIN_MAX, bucketChanges, buildTree, discardConfirm, filterChanges, optimisticStage, listRows, plainRows, splitCommitMessage, sumLines, treeRows, wipCountInputs, wipTarget,
    type LineCounts, type PlainRow, type Row, type TFolder, type WipSection as Section,
  } from './wip/wipTree';
  import { openWipFileMenu, openWipFolderMenu, wipFileActions } from './wip/wipMenus';
  import WipReviewBar from './wip/WipReviewBar.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { activateComposer, cancelDraft, composerMessage, draftInFlight, draftText, liveDraftText, onDraftText, readComposer, startDraft, streamCommitDraft, takePendingDraft, undoCommit, watchComposer, writeComposer } from './commitComposer';
  import { createPushPreview } from './pushPreview.svelte';
  import { formatPushTargetLabel, runPush } from './pushFlow';

  interface Props {
    repoId: string;
    status: RepoStatusResp;
    onstatus: (s: RepoStatusResp) => void;
    /** Called after a successful commit (its sha) so the graph can reload its log. */
    oncommitted: (sha: string) => void;
    onclose?: () => void; // omitted in a sheet with its own close (Threads' commit sheet)
    /** Open the conflict resolver (RepoView's tab) for a conflicted file. */
    onresolve?: () => void;
    /** The repo has a remote: an unpublished branch can still "Commit and
     *  push" (publish). Unknown/false → only a branch with an upstream does. */
    remote?: boolean;
    /** Open the first file's diff on mount (Changes on a desktop, wide
     *  enough to show it beside the list). */
    selectFirst?: boolean;
    /** Every change counts as included while nothing is staged — without
     *  touching the index; the first uncheck (or the commit) writes it. */
    includeAll?: boolean;
  }
  let { repoId, status, onstatus, oncommitted, onclose, onresolve, remote = false, selectFirst = false, includeAll = false }: Props = $props();

  // Single-pass classification over `status.changes` (wip/wipTree.ts).
  const changeBuckets = $derived(bucketChanges(status.changes));
  const conflicted = $derived(changeBuckets.conflicted);
  const unstaged = $derived(changeBuckets.unstaged);
  const untracked = $derived(changeBuckets.untracked);
  const staged = $derived(changeBuckets.staged);
  // Optional review-first layout. Its count comes from git, so partial files
  // stay in the queue until the last unstaged hunk is actually included.
  const reviewKey = 'otto_git_review_first';
  let reviewFirst = $state(lsGet(reviewKey) === '1');
  let reviewing = $state(false);
  let materialized = $state(false);
  const remaining = $derived([...unstaged, ...untracked]);
  function nextChange(start = false): void {
    const index = start ? -1 : remaining.findIndex((file) => file.path === selectedPath);
    const file = remaining[index + 1] ?? remaining[0];
    if (!file) { selectedPath = null; return; }
    stagedView = false;
    selectedPath = file.path;
  }
  function beginReview(): void {
    reviewing = true;
    materialized = true;
    filter = '';
    nextChange(true);
  }
  function toggleReview(): void {
    reviewFirst = !reviewFirst;
    lsSet(reviewKey, reviewFirst ? '1' : '0');
    if (reviewFirst) beginReview();
  }
  function finishReview(): void {
    selectedPath = null;
    reviewing = false;
    void tick().then(() => {
      const edit = panelEl?.querySelector<HTMLButtonElement>('.wc-resume');
      if (edit) edit.click();
      else panelEl?.querySelector<HTMLElement>('.subject-input')?.focus();
    });
  }
  let indexRev = $state(0); // bumped per hunk action: re-read the staged +/− (G-099)
  const virtualAll = $derived(includeAll && !materialized && staged.length === 0 && conflicted.length === 0 && unstaged.length + untracked.length > 0);
  // What the lists show: in the virtual "all included" state every open change sits under Included.
  const inStaged = $derived(virtualAll ? [...unstaged, ...untracked] : staged);
  const inUnstaged = $derived(virtualAll ? [] : unstaged);
  const inUntracked = $derived(virtualAll ? [] : untracked);
  // Bulk actions affect visible rows. The commit includes every staged file.
  let filter = $state('');
  const showFilter = $derived(status.changes.length >= 3 || !!filter);
  const [vStaged, vUnstaged, vUntracked] = $derived([inStaged, inUnstaged, inUntracked].map((l) => filterChanges(l, filter)));
  const matches = $derived(vStaged.length + vUnstaged.length + vUntracked.length);
  const hideDiff = $derived(!!filter.trim() && ![vStaged, vUnstaged, vUntracked].some(rows => rows.some(row => row.path === selectedPath)));
  // The daemon caps untracked rows (a non-ignored build dir can hold 200k):
  // say how many were left out instead of pretending the list is complete.
  const hiddenUntracked = $derived(
    status.untracked_truncated && status.untracked_total != null
      ? Math.max(0, status.untracked_total - untracked.length)
      : 0,
  );

  /** Partially staged: porcelain `MM` — the index and the worktree BOTH differ. */
  const partial = $derived(changeBuckets.partial);

  // ── Commit composer (Summary + Description, joined "subject\n\nbody") ──────
  let subject = $state('');
  let body = $state('');
  let amend = $state(false);
  /** Seeded from commit.gpgsign. A per-commit override leaves the config intact. */
  let signOn = $state(false);
  let signCfg = $state.raw<CommitConfig | null>(null);
  let committing = $state(false), commitError = $state<string | null>(null);
  let composer = $state<ReturnType<typeof WipComposer>>();
  let drafting = $state(false);
  /** When the agent's message landed — drives the byline above the fields. */
  let draftedAt = $state<number | null>(null);
  let draftElapsed = $state(0);
  /** Stream into empty fields until edited, otherwise show a preview. */
  let draftPreview = $state('');
  let streamed = $state.raw<{ s: string; b: string } | null>(null);
  let previewShown = $state(false);
  /** Why the last draft failed, in one line (shown with Retry). */
  let draftError = $state<string | null>(null);

  // Restore the parked draft before wipRequest so an explicit prefill wins.
  let composerRepo = '';
  const stagedSample = $derived(inStaged.slice(0, 32).map((c) => c.path));
  const branchName = $derived(status.branch);
  let otherDraft = $state.raw<ReturnType<typeof activateComposer>>();
  /** Park late drafts for the next mount without interrupting another dialog. */
  let alive = true;
  let draftTick: ReturnType<typeof setInterval> | null = null;
  onDestroy(() => { alive = false; if (draftTick !== null) { clearInterval(draftTick); draftTick = null; } });
  $effect(() => {
    const repo = repoId, branch = branchName;
    const unwatch = untrack(() => {
      if (composerRepo) {
        draftGen++; drafting = false; streamed = null; draftError = null;
        amend = false; commitError = null; selectedPath = null; materialized = reviewing;
      }
      composerRepo = repo;
      otherDraft = activateComposer(repo, branch);
      const saved = readComposer(repo);
      // A rapid external checkout can leave the daemon's three-second
      // overview memo on the old branch. Revalidate when restoring edits.
      if (saved.subject || saved.body || otherDraft) void git.refreshStatus(repo, { force: true });
      subject = saved.subject;
      body = saved.body;
      draftedAt = saved.draftedAt;
      const stop = watchComposer(repo, (committed, next) => {
        if (composerMessage(subject, body) !== committed) return;
        ({ subject, body, draftedAt } = next);
        streamed = next.agent ? { s: subject, b: body } : null;
      });
      const mine = saved.agent || (!subject && !body); // the agent's (or empty) fields catch up on what streamed while away, and take its end without asking
      const parked = takePendingDraft(repo);
      if (parked) { streamed = mine ? { s: subject, b: body } : null; void applyDraft(parked); }
      const running = draftInFlight(repo);
      if (running && !drafting) { streamed = mine ? splitCommitMessage(liveDraftText(repo)) : null; if (streamed) ({ s: subject, b: body } = streamed); void followDraft(running, repo); }
      const unsink = onDraftText(repo, (t) => drafting && showStreamed(t));
      return () => { stop(); unsink(); };
    });
    return unwatch;
  });
  $effect(() => {
    const text = { subject, body, draftedAt, agent: streamed !== null && subject === streamed.s && body === streamed.b };
    untrack(() => {
      if (composerRepo) writeComposer(composerRepo, text, stagedSample, inStaged.length);
    });
  });

  // ── Per-file diff (working tree, server-side scoped) ────────────────────────
  let selectedPath = $state<string | null>(null);
  // Replaced wholesale, never mutated — `$state.raw` skips deep-proxying hunks.
  let diff = $state.raw<DiffResp | null>(null);
  let diffLoading = $state(false);
  /** Non-null when the diff LOAD failed — rendered as an error, not as the
   *  "no textual diff" empty state (an error masquerading as emptiness). */
  let diffError = $state<string | null>(null);
  /** Non-null when an in-place live reload failed — shows a Retry banner and
   *  disables line/hunk staging on the stale diff until refreshed. */
  let diffRefreshError = $state<string | null>(null);
  /** Bumped by the diff error's Retry; the select effect reads it. */
  let diffRetry = $state(0);

  /** Which side to show when a path is staged AND unstaged (default unstaged). */
  let stagedView = $state(false);
  /**
   * Hunk actions rebuild their patch from the server's own `git diff` /
   * `git diff --cached`, so the diff on screen must be exactly one of those or
   * the hunk indices don't line up. `working` (staged + unstaged vs HEAD, plus
   * synthesised untracked diffs) is neither — untracked files keep it and
   * simply get no hunk buttons.
   */
  const selTarget = $derived(wipTarget(status.changes, selectedPath, stagedView));

  // Selection, Retry, focus catch-up and live reads share one owner. An
  // unrelated save must not cancel the selected file’s in-flight refresh.
  let diffRead: AbortController | null = null;
  let diffLiveStale = false;
  const diffLiveAllowed = (): boolean => typeof document === 'undefined' || !document.hidden;
  /** Paths whose stage request is in flight (their boxes wait, G-091); `waiting`: it took over 400 ms (G-090). */
  let busy = $state.raw(new Set<string>());
  let waiting = $state(false);
  const selectedBusy = $derived(selectedPath !== null && busy.has(selectedPath));
  function refetchOpenDiff(path: string, target: typeof selTarget, loading = diffLoading): void {
    diffRead?.abort();
    const ctl = diffRead = new AbortController();
    const current = () => !ctl.signal.aborted && selectedPath === path && selTarget === target;
    void api.get<DiffResp>(wipDiffUrl(repoId, target, path, status.changes), ctl.signal)
      .then((d) => {
        if (!current()) return;
        // Working includes staged deletions under an untracked replacement.
        // Only the new-file half belongs to this row, including its totals.
        if (target === 'working' && d.files.some(f => f.status === 'deleted') &&
          status.changes.some(c => c.path === path && c.kind === 'untracked')) {
          diff = { ...d, files: d.files.filter(f => f.status !== 'deleted'), total_deleted: 0 };
        } else diff = d;
        diffError = diffRefreshError = null;
      })
      .catch((e) => {
        if (!current() || isAbortError(e)) return;
        if (loading) {
          diff = { files: [] };
          diffError = loadErrorText(e);
        } else diffRefreshError = loadErrorText(e) || 'Couldn’t refresh this diff';
      })
      .finally(() => { if (current()) diffLoading = false; });
  }
  $effect(() => {
    const path = selectedPath, target = selTarget;
    void repoId;
    void diffRetry;
    diffLiveStale = false;
    diffRead?.abort();
    diffError = diffRefreshError = null;
    diffLoading = path !== null;
    if (path === null) diff = null;
    // Optimistic staging moves the row before the index changes. Wait for
    // the write to settle before asking git for that side of the diff.
    else if (!selectedBusy) untrack(() => refetchOpenDiff(path, target, true));
    return () => diffRead?.abort();
  });
  $effect(() => {
    const rev = git.liveRev[repoId] ?? 0;
    if (!rev) return;
    untrack(() => {
      if (!selectedPath || selectedBusy || !git.liveTouches(repoId, selectedPath)) return;
      diffLiveStale = !diffLiveAllowed();
      if (!diffLiveStale) refetchOpenDiff(selectedPath, selTarget);
    });
  });
  $effect(() => {
    const catchUp = (): void => {
      if (!diffLiveStale || !diffLiveAllowed()) return;
      diffLiveStale = false;
      if (selectedPath && !selectedBusy) refetchOpenDiff(selectedPath, selTarget);
    };
    window.addEventListener('focus', catchUp);
    document.addEventListener('visibilitychange', catchUp);
    return () => {
      window.removeEventListener('focus', catchUp);
      document.removeEventListener('visibilitychange', catchUp);
    };
  });
  /** Over-cap files ("Load anyway") re-fetch through the same target. */
  const loadWipFile = $derived(wipFileLoader(repoId, selTarget, status.changes));
  const DiffPane = lazyComponent(() => import('./wip/WipDiffPane.svelte'));
  /** A hunk staged / unstaged / discarded from the diff. */
  let hunkBusy = $state(false);
  function onapplied(r: StageHunkResp, shown: DiffResp, path: string, target: string): void {
    if (target === 'staged') materialized = true;
    onstatus(r.status);
    if (alive && selectedPath === path && selTarget === target) {
      if (diff === shown && !diffLoading) {
        diffRead?.abort();
        diff = r.diff;
        diffRefreshError = null;
      } else diffRetry++; // the user or a live reload advanced this same file
    }
    indexRev++;
    if (r.backup_stash) toasts.info('Backup kept in Recovery', r.backup_stash.slice(0, 8));
  }

  /** While all changes are only virtually included, hunks are left out through wip/leavePartOut.ts. */
  const leaveOut = (req: StageHunkReq, hunk: Hunk) => leavePartOut(repoId, inStaged.map((c) => c.path), status.changes, req, hunk).then((r) => { stagedView = true; return r; });

  // Agent UI control (lib/uiCommands/git.ts): a pending WIP request for this
  // repo selects a file's diff and/or prefills the composer — so the user sees
  // what the agent is looking at, and the message it is about to commit.
  $effect(() => {
    const r = git.wipRequest;
    if (!r || r.repoId !== repoId) return;
    untrack(() => {
      const req = git.takeWipRequest(repoId);
      if (!req) return;
      if (req.path !== undefined) {
        stagedView = req.staged ?? false;
        selectedPath = req.path;
      }
      if (req.subject !== undefined || req.body !== undefined) reviewing = false;
      if (req.subject !== undefined) subject = req.subject;
      if (req.body !== undefined) body = req.body;
    });
  });

  // A staged/unstaged move can remove the selected file from the tree entirely
  // (e.g. discard); drop the diff so it doesn't show a stale file.
  $effect(() => {
    if (selectedPath !== null && !changeBuckets.paths.has(selectedPath)) {
      selectedPath = null;
    }
  });

  // ── Keyboard focus across index moves ─────────────────────────────────
  // Staging moves a path to the other list, so Svelte destroys the row —
  // and the focused checkbox with it — and focus fell to <body>. A row
  // control passes its origin; after the new status renders, focus goes to
  // the checkbox now at the same index in the same section (else the last
  // row, else the section heading), and a polite status says what happened.
  type Origin = { section: Section; key: string };
  let panelEl = $state<HTMLDivElement | null>(null);
  let announcement = $state('');
  const diffId = `wp-diff-${Math.random().toString(36).slice(2, 10)}`;
  const rowsOf = (section: Section): { key: string }[] =>
    plain ? plainList.map((r) => ({ key: `f:${r.file.change.path}` })) : section === 'unstaged' ? unstagedRows : section === 'untracked' ? untrackedRows : stagedRows;
  const indexOf = (origin: Origin | undefined): number =>
    origin ? Math.max(0, rowsOf(origin.section).findIndex((r) => r.key === origin.key)) : -1;

  async function settleFocus(origin: Origin | undefined, before: number, message: string): Promise<void> {
    announcement = '';
    await tick();
    announcement = message;
    if (!origin) return;
    const rows = rowsOf(origin.section);
    // A plain row stays where it is, and so does the focus in it.
    if (plain && rows.some((r) => r.key === origin.key) && document.activeElement?.closest('.wp-plain')) return;
    // An emptied Untracked section unmounts: fall back to the Staged header.
    const head =
      panelEl?.querySelector<HTMLElement>(`[data-wp-head="${origin.section}"]`) ??
      panelEl?.querySelector<HTMLElement>('[data-wp-head="staged"]');
    if (rows.length === 0) {
      head?.focus();
      return;
    }
    const key = plain && rows.some((r) => r.key === origin.key) ? origin.key : rows[Math.min(before, rows.length - 1)].key;
    const list = panelEl?.querySelector(plain ? '.wp-plain' : `.wp-rows[data-section="${origin.section}"]`);
    const boxes = Array.from(list?.querySelectorAll<HTMLInputElement>('input[type="checkbox"][data-row-key]') ?? []);
    (boxes.find((b) => b.dataset.rowKey === key) ?? boxes.at(-1) ?? head)?.focus();
  }

  const pathsLabel = (paths: string[]): string => (paths.length === 1 ? paths[0] : plural(paths.length, paths.some(p => p.endsWith('/')) ? 'path' : 'file'));

  // The file list updates optimistically. The commit and draft endpoints
  // read the real index, so wait for its write before enabling either.
  const staging = $derived(busy.size > 0 || hunkBusy);
  const draftable = $derived(!staging && changeBuckets.draftable);
  let stageWave = 0, stageWrites = 0;
  let overlappingStage = false;
  async function stagePaths(paths: string[], stage: boolean, origin?: Origin): Promise<void> {
    if (committing || hunkBusy || paths.length === 0 || paths.some((p) => busy.has(p))) return;
    const virtual = virtualAll && !stage;
    // Materializing the virtual selection changes the meaning of every
    // checkbox, including the unchecked path omitted from the write.
    const affected = virtual ? inStaged.map((c) => c.path) : paths;
    if (!stage) materialized = true; // Unchecking the final real row must not bring back “include all”.
    if (virtual) {
      // Leaving a file out of the virtual "all included" stages the rest (read before materializing empties inStaged).
      const excluded = new Set(paths);
      paths = affected.filter((p) => !excluded.has(p));
      if (paths.length === 0) {
        await settleFocus(origin, 0, 'No files included');
        return;
      }
      stage = true;
    }
    const before = indexOf(origin), prev = status, id = repoId, branch = branchName;
    const active = () => alive && repoId === id && branchName === branch;
    // The row moves now (G-088); the daemon's status replaces the guess, a failure restores the old one.
    const guess = optimisticStage(status, paths, stage);
    if (++stageWrites > 1) overlappingStage = true;
    const wave = ++stageWave;
    busy = new Set([...busy, ...affected]);
    const slow = setTimeout(() => (waiting = true), 400);
    onstatus(guess);
    void settleFocus(origin, before, `${stage ? 'Staged' : 'Unstaged'} ${pathsLabel(paths)}`);
    try {
      const fresh = await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(id)}/${stage ? 'stage' : 'unstage'}`, { paths });
      if (active() && !overlappingStage) onstatus(fresh);
    } catch (e) {
      if (!active()) return;
      if (virtual) materialized = false;
      if (!overlappingStage) {
        const fresh = await gitApi.status(id, { fresh: true }).catch(() => prev);
        if (active() && wave === stageWave) onstatus(fresh);
      }
      toastError(`Couldn’t ${stage ? 'stage' : 'unstage'} ${pathsLabel(paths)}`, e);
    } finally {
      // The daemon releases the repo lock before reading status. Responses
      // may arrive in either order. Reconcile once when the last write lands.
      if (--stageWrites === 0 && overlappingStage) {
        overlappingStage = false;
        const last = stageWave;
        const fresh = await gitApi.status(id, { fresh: true }).catch(() => null);
        if (active() && last === stageWave) {
          if (fresh) onstatus(fresh);
          else void git.refreshStatus(id, { force: true });
        }
      }
      indexRev++; // An optimistic row can have the same path and kind as the final index.
      clearTimeout(slow);
      const remaining = new Set(busy);
      for (const path of affected) remaining.delete(path);
      busy = remaining;
      if (busy.size === 0) waiting = false;
    }
  }

  async function discardPaths(paths: string[], label: string, section: Section = 'staged', origin?: Origin): Promise<void> {
    if (paths.length === 0) return;
    const before = indexOf(origin), id = repoId, branch = branchName;
    const active = () => alive && repoId === id && branchName === branch;
    const publish = (s: RepoStatusResp) => {
      if (active()) onstatus(s);
      else git.setStatus(id, s);
      if (typeof window !== 'undefined') window.dispatchEvent(new CustomEvent('otto:git-worktree-discarded', { detail: { repoId: id, paths } }));
    };
    const keepStaged = section !== 'staged';
    const { message, ...ask } = discardConfirm(section, label, paths, status.changes);
    const ok = await confirmer.ask(message, { ...ask, danger: true });
    if (!ok || !active()) return;
    try {
      const req: DiscardReq = keepStaged ? { paths, keep_staged: true } : { paths };
      const s = await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(id)}/discard`, req);
      publish(s);
      // An unstaged discard can leave a staged change on the same path.
      const stillChanged = new Set(s.changes.filter((c) => !keepStaged || c.unstaged).map((c) => c.path));
      const left = paths.filter((p) => stillChanged.has(p));
      if (active()) await settleFocus(origin, before, left.length ? `Discard incomplete for ${pathsLabel(left)}` : `Discarded ${pathsLabel(paths)}`);
      if (left.length > 0) {
        toasts.error(
          'Discard incomplete',
          `${left.length} file${left.length === 1 ? ' still has' : 's still have'} changes: ${left.slice(0, 3).join(', ')}${left.length > 3 ? '…' : ''}`,
        );
      } else {
        const action = s.backup_stash ? {
          label: 'Undo',
          run: () => api.post<RepoStatusResp>(`/repos/${encodeURIComponent(id)}/stash`, { op: 'apply', sha: s.backup_stash })
            .then(publish, (e) => void toastError('Couldn’t undo the discard', e)),
        } : undefined;
        toasts.push('info', `Discarded ${plural(paths.length, paths.some(p => p.endsWith('/')) ? 'path' : 'file')}`, undefined, 8000, { action });
      }
    } catch (e) {
      toastError('Couldn’t discard the changes', e);
    }
  }

  function fileMenu(e: MouseEvent, c: FileChange, section: Section, mixed = false): void {
    openWipFileMenu(e, c, section, (p, s) => void stagePaths(p, s), (p, l, sec) => void discardPaths(p, l, sec), repoId, mixed);
  }
  function folderMenu(e: MouseEvent, node: TFolder, section: Section): void {
    openWipFolderMenu(e, node, section, (p, s) => void stagePaths(p, s), (p, l, sec) => void discardPaths(p, l, sec));
  }

  // ── Rows: a plain list, or for a large change the folder tree or a flat list ───────
  // The view is a per-viewer convenience (lib/storage swallows a blocked
  // localStorage). Folders fold by "section:path" so the same folder can fold
  // independently per section; one never toggled auto-collapses past
  // AUTO_COLLAPSE_FILES (wipTree.ts). Both views window, so a 20k-file
  // list costs what a 50-file one does.
  const VIEW_KEY = 'otto.git.wip.view';
  // On a short phone, two ancestor folders can fill the visible list.
  // Preserve an explicit grouping preference through rotation.
  let chosenView = $state(lsGet(VIEW_KEY));
  const plain = $derived(chosenView !== 'tree' && !reviewing && status.changes.length + hiddenUntracked <= PLAIN_MAX);
  const plainList = $derived(plain ? plainRows(vStaged, vUnstaged, vUntracked) : []);
  const treeView = $derived(!plain && (chosenView ? chosenView === 'tree' : !viewport.isShort));
  const folders = $derived(changeBuckets.folders);
  /** The list's bulk actions, in the commit card's ⋯. */
  const fileActions = () => wipFileActions({
    staged: vStaged, unstaged: vUnstaged, untracked: vUntracked, filtered: !!filter.trim(), treeView, folders, toggleView,
    stage: (paths, stage) => void stagePaths(paths, stage), discard: (paths, label, section) => void discardPaths(paths, label, section),
  });
  function toggleView(): void {
    chosenView = treeView ? 'list' : 'tree';
    lsSet(VIEW_KEY, chosenView);
  }
  let folds = $state.raw<Map<string, boolean>>(new Map());
  function isCollapsed(key: string, node: TFolder): boolean {
    return folds.get(key) ?? node.files.length > AUTO_COLLAPSE_FILES;
  }
  function toggleFolder(key: string, node: TFolder): void {
    const next = new Map(folds);
    next.set(key, !isCollapsed(key, node));
    folds = next;
  }
  // Separate tree construction/sorting from collapse projection so folder toggles
  // only walk visible rows instead of rebuilding and re-sorting the tree.
  const unstagedTree = $derived(treeView ? buildTree(vUnstaged) : []);
  const untrackedTree = $derived(treeView ? buildTree(vUntracked) : []);
  const stagedTree = $derived(treeView ? buildTree(vStaged) : []);
  const unstagedList = $derived(!treeView ? listRows(vUnstaged) : []);
  const untrackedList = $derived(!treeView ? listRows(vUntracked) : []);
  const stagedList = $derived(!treeView ? listRows(vStaged) : []);
  const unstagedRows = $derived(treeView ? treeRows(unstagedTree, (n) => isCollapsed(`unstaged:${n.path}`, n)) : unstagedList);
  const untrackedRows = $derived(treeView ? treeRows(untrackedTree, (n) => isCollapsed(`untracked:${n.path}`, n)) : untrackedList);
  const stagedRows = $derived(treeView ? treeRows(stagedTree, (n) => isCollapsed(`staged:${n.path}`, n)) : stagedList);
  // Each section is WINDOWED against the shared `.wp-scroll` scroller: only
  // the rows in view (+ overscan) mount, between spacers sized to the rest;
  // ⌘F searches every row.
  const unstagedWin = new ListWindow('.wp-file, .wp-folder');
  const untrackedWin = new ListWindow('.wp-file, .wp-folder');
  const stagedWin = new ListWindow('.wp-file, .wp-folder');
  $effect(() => unstagedWin.findRows(() => null, () => unstagedRows, (r) => r.node.name));
  $effect(() => untrackedWin.findRows(() => null, () => untrackedRows, (r) => r.node.name));
  $effect(() => stagedWin.findRows(() => null, () => stagedRows, (r) => r.node.name));

  // Section collapse (all open by default; folding is still handy).
  let sectionOpen = $state<Record<Section, boolean>>({ unstaged: true, untracked: true, staged: true });

  // Later sections sit BELOW earlier ones: when rows (or a fold) change, their
  // offset in the scroller moves without a scroll.
  $effect(() => {
    void unstagedRows.length;
    void untrackedRows.length;
    void stagedRows.length;
    void sectionOpen.unstaged;
    void sectionOpen.untracked;
    void sectionOpen.staged;
    unstagedWin.refresh();
    untrackedWin.refresh();
    stagedWin.refresh();
  });

  /** Highlight a row as the open diff — for a partially staged path only on
   *  the side the diff shows. */
  const isSelected = (section: Section) => (path: string): boolean =>
    selectedPath === path && (!partial.has(path) || (section === 'staged') === stagedView);
  const plainSelected = (r: PlainRow): boolean => (r.mixed ? selectedPath === r.file.change.path : isSelected(r.section)(r.file.change.path));
  /** A partially staged path is in both lists: open the side clicked. A second click closes the diff. */
  function selectFile(path: string, section: Section, same = isSelected(section)(path)): void {
    stagedView = section === 'staged'; selfOpened = null;
    selectedPath = same ? null : path;
    // Narrow (the diff stacked under the list): bring the opened diff into view.
    if (selectedPath !== null) void tick().then(() => panelEl?.querySelector('.wp-diff')?.scrollIntoView({ block: 'nearest' }));
  }

  const counts = wipLineCounts(() => wipCountInputs(repoId, unstaged, staged, git.liveRev[repoId], status.branch, status.ahead, indexRev + (git.indexRev[repoId] ?? 0), untracked, !includeAll));
  const includedCounts = $derived(virtualAll ? counts.unstaged : counts.staged);
  const totals = $derived(includeAll || conflicted.length || hiddenUntracked ? null : counts.totals);

  const rowNav = wipRowNav(() => selectedPath !== null, (section, path) => {
    stagedView = section === 'staged';
    selectedPath = path;
  });

  // Repo signing defaults; a failed read says so with Retry (the toggle stays usable).
  let signCfgError = $state(false);
  let signCfgLoading = $state(false);
  let signCfgSeq = 0;
  // Read when the card's ⋯ opens (Sign shows the repo default), not on every open.
  function loadSignCfg(id: string): Promise<void> {
    const seq = ++signCfgSeq;
    signCfgError = false;
    signCfgLoading = true;
    return api
      .get<CommitConfig>(`/repos/${encodeURIComponent(id)}/commit-config`)
      .then((c) => {
        if (seq !== signCfgSeq) return;
        signCfg = c;
        signOn = c.gpgsign;
      })
      .catch(() => {
        if (seq !== signCfgSeq) return;
        signCfgError = true;
        announce('Couldn’t read signing settings.');
      })
      .finally(() => {
        if (seq === signCfgSeq) signCfgLoading = false;
      });
  }
  // Amend: HEAD's subject is shown as the PLACEHOLDER, never copied into the
  // field. An empty subject commits `--amend --no-edit`, which keeps the WHOLE
  // previous message — copying only the subject in (the log has no body) and
  // committing it replaced the message and silently dropped its description.
  let amendSubject = $state('');
  $effect(() => {
    if (!amend) return;
    const id = repoId; void status.branch; void status.ahead; let live = true; amendSubject = '';
    void api.get<CommitInfo[]>(`/repos/${encodeURIComponent(id)}/log?limit=1&skip=0`).then((commits) => {
      if (live && amend && id === repoId) amendSubject = commits[0]?.subject ?? '';
    }).catch(() => {});
    return () => { live = false; };
  });
  // Run the costly --contains walk only while amending, then only if HEAD may have moved.
  let headRemotes = $state.raw<string[] | null>(null);
  $effect(() => {
    if (!amend) return;
    const id = repoId;
    void status.branch;
    void status.ahead;
    headRemotes = null;
    let live = true;
    void api.get<HeadRemotesResp>(`/repos/${encodeURIComponent(id)}/head/remotes`).then((r) => {
      if (live && id === repoId) headRemotes = r.remotes;
    }).catch(() => {});
    return () => { live = false; };
  });
  // Warn before amending a published commit that the next push will need force with lease.
  const amendPublished = $derived(amend ? amendPublishedAt(status.upstream, status.ahead, headRemotes) : null);

  const canCommit = $derived(
    !committing && !staging && !drafting && (subject.trim() !== '' || amend) && (inStaged.length > 0 || amend),
  );
  // A draft can come from unstaged changes, so explain why Commit is disabled.
  const commitHint = $derived(
    staging ? 'Updating included files…'
      : committing || drafting || canCommit ? ''
      : inStaged.length === 0 && !amend
        ? unstaged.length + untracked.length > 0
          ? 'Include a file to commit'
          : 'Nothing to commit'
        : subject.trim() === '' && !amend
          ? 'Write a summary to commit'
          : '',
  );
  /** ⌘/Ctrl+Enter pushes too when there is somewhere to push, as its hint says. Plain Enter keeps its usual meaning. */
  function commitKey(e: KeyboardEvent): void {
    if (e.key !== 'Enter' || !(e.metaKey || e.ctrlKey) || e.isComposing) return;
    e.preventDefault();
    if (canCommit && !reviewing) void commit(!!pushTo);
  }
  const preview = createPushPreview(() => ({
    revision: git.refsRev[repoId], repoId, branch: status.branch, upstream: status.upstream, enabled: !!status.upstream || remote,
  }));
  const pushTo = $derived(formatPushTargetLabel(preview.target, status.branch, status.upstream, false));

  // Changes opens on the first file's diff (once per mount). On a phone a diff is a page
  // of its own: one that opened by itself gives way to the files when the window narrows.
  let firstPicked = false, selfOpened: string | null = null;
  $effect(() => { if (viewport.navDrawer && untrack(() => !reviewing && selectedPath === selfOpened)) selectedPath = null; });
  $effect(() => {
    if (firstPicked) return;
    if (reviewFirst && remaining.length && !conflicted.length) {
      firstPicked = true;
      if (untrack(() => selectedPath === null)) untrack(beginReview);
      return;
    }
    if (!selectFirst) return;
    const row = plainList[0], first = row?.file.change ?? inStaged[0] ?? inUnstaged[0] ?? inUntracked[0];
    if (!first) return;
    firstPicked = true;
    untrack(() => {
      if (selectedPath === null) { selectFile(first.path, row?.section ?? (inStaged[0] ? 'staged' : first.kind === 'untracked' ? 'untracked' : 'unstaged')); selfOpened = selectedPath; }
    });
  });

  // The agent drafts the message ONLY when the person asks ("Draft with
  // agent"): never on open, on a change to the included files, or on a
  // timer — each draft is an agent turn that spends the person's tokens.
  $effect(() => {
    if (drafting && inStaged.length === 0) untrack(stopDraft);
  });
  let draftGen = 0;
  async function draftMessage(): Promise<void> {
    if (drafting || committing || inStaged.length === 0 || !draftable) return;
    const repo = repoId;
    if (streamed && subject === streamed.s && body === streamed.b) { subject = ''; body = ''; } // a failed stream's own text: Retry replaces it
    const into = !subject.trim() && !body.trim();
    streamed = into ? { s: '', b: '' } : null;
    const p = startDraft(repo, (signal) => streamCommitDraft(repo, (t) => draftText(repo, t), signal));
    await followDraft(p, repo);
  }
  function split(t: string): { s: string; b: string } {
    const i = t.indexOf('\n');
    return i < 0 ? { s: t, b: '' } : { s: t.slice(0, i), b: t.slice(i + 1).replace(/^\n+/, '') };
  }
  function showStreamed(t: string): void {
    draftPreview = t;
    if (!streamed || subject !== streamed.s || body !== streamed.b) { streamed = null; previewShown = true; return; }
    streamed = split(t);
    ({ s: subject, b: body } = streamed);
  }
  function stopDraft(): void {
    draftGen++;
    cancelDraft(repoId);
    if (draftTick !== null) { clearInterval(draftTick); draftTick = null; }
    drafting = false;
    // Stop keeps what has arrived in the fields; a preview under typed text goes.
    if (streamed && subject === streamed.s && body === streamed.b && draftPreview.trim()) { void applyDraft({ message: draftPreview, from_staged: true }); }
    else { previewShown = false; toasts.info('Draft canceled'); }
  }
  async function followDraft(p: Promise<DraftCommitMessageResp>, repo: string): Promise<void> {
    const gen = typeof draftGen === 'number' ? ++draftGen : 0;
    const current = () => typeof draftGen !== 'number' || gen === draftGen;
    drafting = true; draftElapsed = 0; draftPreview = liveDraftText(repo); draftError = null; previewShown = false;
    const draftStartedAt = Date.now(); const tick = setInterval(() => { if (typeof document === 'undefined' || !document.hidden) draftElapsed = Math.floor((Date.now() - draftStartedAt) / 1000); }, 1000);
    if (typeof draftTick !== 'undefined') { if (draftTick !== null) clearInterval(draftTick); draftTick = tick; }
    try {
      const d = await p;
      if (!alive || repo !== repoId || !current()) return;
      await applyDraft(d);
    } catch (e) {
      const aborted = typeof isAbortError === 'function' && isAbortError(e);
      if (alive && repo === repoId && current() && !aborted) {
        draftError = typeof loadErrorText === 'function' ? loadErrorText(e) : 'Couldn’t draft commit message.';
      }
    } finally {
      clearInterval(tick);
      if (typeof draftTick !== 'undefined' && draftTick === tick) draftTick = null;
      if (current()) drafting = false;
    }
  }

  /** Put an agent draft into the fields — asking first over typed text. */
  async function applyDraft(d: DraftCommitMessageResp): Promise<void> {
    if (!alive) return;
    const text = d.message.trim();
    // Never overwrite what the person already typed without asking (the
    // fields holding exactly what streamed in are the agent's, not theirs).
    const generation = draftGen;
    const ours = streamed !== null && subject === streamed.s && body === streamed.b;
    streamed = null;
    if (!ours && (subject.trim() || body.trim())) {
      const ok = await confirmer.ask(
        'The agent’s message will replace the summary and description you have typed.',
        { title: 'Replace your title and description?', confirmLabel: 'Replace', cancelLabel: 'Keep mine', danger: false },
      );
      if (!alive || generation !== draftGen) return;
      if (!ok) { draftedAt = null; return; }
    }
    draftedAt = Date.now();
    ({ s: subject, b: body } = split(text));
  }

  async function commit(push = false): Promise<void> {
    if (committing || staging) return;
    const claim = claimCommit(repoId, push);
    if (!claim) return;
    try { await submitCommit(repoId, push, claim.startPush); }
    finally { claim.release(); }
  }
  async function submitCommit(repoId: string, push: boolean, startPush: () => void): Promise<void> {
    committing = true;
    const target = preview.target, branch = branchName, committed = oncommitted;
    let pushed: { branch: string; upstream: string | null; sha: string } | null = null;
    const submitted = { subject, body, draftedAt };
    const ownsDraft = () => alive && composerRepo === repoId && branchName === branch;
    const options = { amend, sign: signCfg || signOn ? signOn : undefined };
    const rewrote = options.amend && amendPublished !== null;
    try {
      const message = composerMessage(submitted.subject, submitted.body);
      if (virtualAll) {
        const staged = await git.stage(repoId, inStaged.map((c) => c.path));
        if (staged.status_error || staged.branch !== branch || branchName !== branch) {
          throw new Error('Couldn’t verify the original branch after staging. Check the branch and included files before retrying.');
        }
      }
      const r = await git.commit(repoId, { message, ...options });
      toasts.push('success', 'Committed', r.sha.slice(0, 8), 10_000, options.amend ? {} : { action: {
        label: 'Undo', run: async () => {
          const restored = await undoCommit(repoId, r.sha, submitted, branch);
          git.bumpRefs(repoId);
          if (!ownsDraft()) { void git.refreshStatus(repoId, { force: true }); return; }
          onstatus(restored);
          if (!subject && !body) ({ subject, body, draftedAt } = readComposer(repoId));
        },
      } });
      if (ownsDraft()) {
        commitError = null;
        amend = false;
        selectedPath = null;
      }
      onstatus(r.status);
      if (push && r.status.branch) pushed = { branch, upstream: r.status.upstream, sha: r.sha };
      if (composerRepo === repoId && (!alive || branchName === branch) && (!r.status.branch || r.status.branch === branch)) committed(r.sha);
    } catch (e) {
      if (e instanceof CommitCanceled) { if (ownsDraft()) commitError = null; return; }
      const report = loadErrorText(e);
      if (ownsDraft()) { commitError = report; await tick(); }
      // The response can arrive after switching repositories or leaving Changes.
      if (!ownsDraft() || !composer?.revealFailure()) toasts.error('Couldn’t commit the changes', report.split('\n')[0]);
    } finally { committing = false; }
    if (!pushed) return;
    startPush();
    await runPush(repoId, pushed, onstatus, { rewrote, sourceSha: pushed.sha, preview: target });
  }
</script>

{#snippet section(id: Section, title: string, changes: FileChange[], rows: Row[], lw: ListWindow, empty: string, counts: LineCounts | null)}
  <WipSection section={id} {title} count={changes.length} included={includeAll && id === 'staged' ? inStaged : undefined} {rows} {lw} {empty} tree={treeView} {partial} {counts} {diffId} {busy} locked={committing || hunkBusy} {waiting}
    bind:open={() => sectionOpen[id], (v) => (sectionOpen[id] = v)}
    all={changes.map((c) => c.path)}
    selected={isSelected(id)}
    collapsed={(n) => isCollapsed(`${id}:${n.path}`, n)}
    ontoggle={(n) => toggleFolder(`${id}:${n.path}`, n)}
    onstage={(paths, origin) => void stagePaths(paths, id !== 'staged', origin)}
    ondiscard={(paths, label, origin) => void discardPaths(paths, label, id, origin)}
    onselect={(path) => selectFile(path, id)}
    onfilemenu={(e, c) => fileMenu(e, c, id)}
    onfoldermenu={(e, n) => folderMenu(e, n, id)}
    footer={id === (virtualAll ? 'staged' : 'untracked') ? untrackedCap : undefined} large={status.large_files}
  />
{/snippet}

{#snippet untrackedCap()}
  {#if hiddenUntracked > 0}
    <p class="wp-untracked-cap" role="note">
      <Icon name="info" size={12} />
      <span
        >{INT_FMT.format(hiddenUntracked)} more untracked {hiddenUntracked === 1 ? 'file' : 'files'} not shown{virtualAll ? ' and not included' : ''}. If they’re
        build output or dependencies, add them to <code>.gitignore</code>.</span
      >
    </p>
  {/if}
{/snippet}

{#snippet signError()}
  {#if signCfgError}
    <LoadState variant="compact" what="signing settings" errorTitle="Couldn’t read signing settings" error="Check the repository’s git config." loading={signCfgLoading} empty onretry={() => loadSignCfg(repoId)} />
  {/if}
{/snippet}

<div class="wip-panel" class:reading={(viewport.navDrawer || reviewing) && selectedPath !== null} bind:this={panelEl}>
  <div class="sr-only" role="status" aria-live="polite">{announcement}</div>
  <WipHead bind:filter {showFilter} hiddenIncluded={inStaged.length - vStaged.length} total={includeAll ? undefined : status.changes.length + hiddenUntracked} {totals}
    {plain} open={inUnstaged.length + inUntracked.length} shown={vUnstaged.length + vUntracked.length} locked={committing || staging}
    oninclude={() => void stagePaths([...vUnstaged, ...vUntracked].map((c) => c.path), true)} {folders} {treeView} ontoggleview={toggleView} {onclose} />

  {#if reviewing && !selectedPath}
    <WipReviewBar count={remaining.length} onready={finishReview} onnext={() => nextChange()} />
  {/if}
  <div class="wp-body" class:has-diff={selectedPath !== null && !hideDiff}>
    <div class="wp-scroll" {@attach rowNav} use:pullToRefresh={committing || staging || (viewport.navDrawer && selectedPath !== null) ? undefined : git.refreshStatus.bind(git, repoId, { force: true })}>
      {#if conflicted.length}
        <WipConflicts {conflicted} {repoId} {onstatus} {onresolve} />
      {/if}

      <!-- Checked = in the commit (staged); uncheck to leave a file out. -->
      {#snippet included()}
        {@render section('staged', 'Included', vStaged, stagedRows, stagedWin, filter.trim() ? 'No matching files.' : 'Nothing included yet — check a file below.', includedCounts)}
      {/snippet}
      {#if plain}
        <WipPlainList rows={plainList} selected={plainSelected} {partial} counts={{ staged: includedCounts, unstaged: counts.unstaged, untracked: counts.untracked }}
          {diffId} {busy} locked={committing || hunkBusy} {waiting} large={status.large_files}
          onstage={(paths, stage, r) => void stagePaths(paths, stage, { section: r.section, key: `f:${r.file.change.path}` })}
          ondiscard={(r) => void discardPaths([r.file.change.path], r.file.change.path, r.section, { section: r.section, key: `f:${r.file.change.path}` })}
          onselect={(r) => selectFile(r.file.change.path, r.section, plainSelected(r))} onmenu={(e, c, r) => fileMenu(e, c, r.section, r.mixed)} />
        {#if !plainList.length && !conflicted.length}<p class="wp-none">{filter.trim() ? 'No matching files.' : 'No changes.'}</p>{/if}
      {:else}
      {#if !reviewing && (!filter.trim() || vStaged.length || !matches)}{@render included()}{/if}
      {#if vUnstaged.length > 0}
        {@render section('unstaged', 'Not included', vUnstaged, unstagedRows, unstagedWin, filter.trim() ? 'No matching files.' : 'Everything is included.', counts.unstaged)}
      {/if}
      {#if vUntracked.length > 0 || (hiddenUntracked > 0 && !virtualAll)}
        {@render section('untracked', 'New files, not included', vUntracked, untrackedRows, untrackedWin, filter.trim() ? 'No matching files.' : 'No new files shown.', counts.untracked)}
      {/if}
      {#if reviewing}{@render included()}{/if}
      {/if}
    </div>

    <!-- Sibling scroll regions keep the diff reachable on long changesets. -->
    {#if selectedPath !== null && !hideDiff}
      {@const path = selectedPath}
      <LazyMount lazy={DiffPane} what="the diff" variant="panel">{#snippet children(Pane)}
        <Pane {path} sourceUrl={wipDiffUrl(repoId, selTarget, path, status.changes)} review={reviewing ? {
          count: remaining.length, onnext: () => nextChange(), onready: finishReview,
          oninclude: selTarget !== 'staged' && !staging && !conflicted.length ? () => void stagePaths([path], true) : undefined,
        } : undefined} id={diffId} both={partial.has(path)} bind:stagedView {diff} loading={diffLoading} error={diffError} refreshError={diffRefreshError} {repoId}
          loadFile={loadWipFile} wip={selTarget === 'working' || diffRefreshError || diffLoading || committing || staging ? undefined : { target: virtualAll ? 'staged' : selTarget, apply: virtualAll ? leaveOut : undefined, onapplied, onbusy: (v: boolean) => (hunkBusy = v) }}
          onretry={() => { diffRefreshError = null; diffRetry++; }} onclose={() => (selectedPath = null)} onpickhunks={virtualAll && selTarget !== 'working' ? () => (materialized = true) : undefined} />
      {/snippet}</LazyMount>
    {/if}

  </div>

  <!-- Outside the scroll regions so the action follows the files at any list size. -->
  {#if !reviewing}
    <WipComposer bind:this={composer} {reviewFirst} ontogglereview={toggleReview} {otherDraft} reading={selectedPath !== null}
      bind:subject bind:body bind:amend bind:signOn
      {amendSubject} {amendPublished} {drafting} {draftElapsed} {draftable} {draftedAt} draftPreview={previewShown ? draftPreview : ''} {draftError}
      {committing} {staging} {canCommit} {commitHint} stagedCount={inStaged.length} partly={partial.size} totalCount={status.changes.length + hiddenUntracked} {fileActions}
      lines={plain && includeAll && includedCounts ? sumLines(inStaged.map((c) => c.path), includedCounts) : null} {pushTo} staleDestination={preview.stale} {signCfg} {signError} {repoId} {commitError} ondismisserror={() => (commitError = null)}
      onkey={commitKey} ondraft={draftMessage} onstopdraft={stopDraft} oncommit={(push) => void commit(push)}
      onoptions={() => (signCfg || signCfgLoading ? undefined : loadSignCfg(repoId))}
    />
  {/if}
</div>

<style>
  .wip-panel {
    --wp-list: clamp(300px, 26%, 360px);
    container: wip / inline-size;
    position: relative;
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    background: var(--bg);
  }
  /* A phone cannot stack three scroll regions. Keep the files and draft
     mounted behind the reader, preserving the list position on return. */
  .wip-panel:has(:global(.wp-composer.editor-only)) :is(:global(.wp-head), .wp-body) { display: none; }
  .reading:has(:global(.wp-diff)) :is(:global(.wp-head), .wp-scroll, :global(.wp-composer)) { visibility: hidden; }
  .reading .wp-body.has-diff { display: flex; }
  .reading .wp-body.has-diff .wp-scroll { flex: 1; max-height: none; }
  .reading .wp-body.has-diff :global(.wp-diff) { position: absolute; inset: 0; background: var(--bg); }
  .wp-body {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .wp-scroll {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
  }
  /* With a diff open the list yields (capped, still scrollable) and the diff keeps half the body (the composer squeezed it to a header); the body scrolls. */
  .wp-body.has-diff .wp-scroll { flex: 0 1 auto; max-height: 45%; }
  .wp-body.has-diff { overflow-y: auto; overscroll-behavior: contain; } .wp-body.has-diff :global(.wp-diff) { min-height: 50%; }
  /* Wide: files and message in one column, the diff full height beside them. */
  @container wip (min-width: 760px) {
    .wip-panel:not(.reading):has(.wp-body.has-diff) > :is(:global(.wp-head), .wp-body, :global(.wp-composer)) { inline-size: var(--wp-list); }
    .wip-panel:not(.reading) .wp-body.has-diff .wp-scroll { flex: 1; max-height: none; }
    .wip-panel:not(.reading) .wp-body.has-diff :global(.wp-diff) {
      position: absolute;
      inset-block: 0;
      inset-inline: var(--wp-list) 0;
      border-block-start: none;
      border-inline-start: 1px solid var(--border);
    }
  }
  .wp-none { margin: 0; padding: 8px 16px; font-size: var(--fs-s); color: var(--text-dim); }
  .wp-untracked-cap {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    margin: 4px 10px 6px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--text);
    font-size: var(--fs-xs);
    line-height: 1.4;
  }
  .wp-untracked-cap code { font-size: var(--fs-xs); }
</style>
