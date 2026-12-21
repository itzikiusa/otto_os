// Contract mirror: git-merge. Part of lib/api/types (see ../types.ts, the barrel).
// Mirrors docs/contracts/api.md + ws.md — change them together.

import type {
  Id,
} from './core';
import type {
  GitOpInProgress, RepoStatusResp,
} from './git';

// --- Local merge + conflict resolution (#4) ---

/** Strategy for a local branch merge. */
export type LocalMergeStrategy = 'merge_commit' | 'ff' | 'ff_only' | 'squash';

/** `POST /repos/{id}/merge` — merge `source` into `target`. */
export interface MergeBranchReq {
  source: string;
  target: string;
  strategy: LocalMergeStrategy;
  /** When true and the tree is dirty, stash → merge → pop. Default false. */
  auto_stash?: boolean;
}

/** Outcome of a local merge / merge-completion. Conflicts are a normal result. */
export interface MergeResult {
  status: 'merged' | 'conflicts' | 'up_to_date' | 'paused';
  commit: string | null;
  conflicted_files: string[];
  repo_status: RepoStatusResp;
  /** Optional note (e.g. auto-stash outcome) to surface as a toast. */
  note?: string | null;
}

/** `POST /repos/{id}/merge/preview` — dry-run conflict check (no tree mutation). */
export interface MergePreviewReq {
  source: string;
  target: string;
  /** Merge base instead of the computed one: `<sha>^` predicts a cherry-pick of `<sha>`. */
  base?: string;
}

/** Result of a merge dry-run. */
export interface MergePreview {
  conflicts: boolean;
  conflicted_files: string[];
  up_to_date: boolean;
  /** Set when the dry-run could not tell (git's reason): `conflicts: false`
   *  is then "unknown", not "merges cleanly". Absent from older daemons. */
  unknown?: string;
}

/** `GET /repos/{id}/merge/status` */
export interface MergeConflictStatus {
  /** True when any resolvable operation is underway OR conflicted files exist. */
  merging: boolean;
  /** Which operation; absent/undefined for conflicts with no state file
   *  (a conflicting stash pop / squash). */
  op?: GitOpInProgress | null;
  /** Incoming (theirs) side: the branch merged in, or the branch a rebase replays. */
  source: string | null;
  /** Ours side when it isn't the checked-out branch (what a rebase replays onto). */
  ours?: string | null;
  conflicted_files: string[];
  /** Where a paused rebase is (G-253); absent for other operations and older daemons. */
  step?: OpStep;
}

/** A paused rebase's position: commit `index` of `total` and why it stopped. */
export interface OpStep {
  index: number;
  total: number;
  sha?: string;
  subject?: string;
  /** 'conflict' | 'edit' (a planned edit stop) | 'stop' (break, exec, …). */
  reason: string;
}

/** One segment of a conflicted file. */
export type ConflictSegment =
  | { kind: 'context'; lines: string[] }
  | { kind: 'conflict'; ours: string[]; theirs: string[]; base: string[] };

/** `GET /repos/{id}/conflict?path=<p>` */
export interface ConflictFile {
  ours_present: boolean;
  theirs_present: boolean;
  worktree_present: boolean;
  trailing_newline: boolean;
  path: string;
  is_binary: boolean;
  segments: ConflictSegment[];
  /** The sides as git's index holds them (base/ours/theirs), independent of the
   *  markers in the working file (G-254). A side is null when absent, binary or
   *  over 1 MiB; the whole field is absent on older daemons. */
  stages?: { base: string | null; ours: string | null; theirs: string | null };
}

/** `POST /repos/{id}/conflict/resolve` — send `content` (the rebuilt file), or
 *  `side` to take one side wholesale (`content` is ignored then). `content` is
 *  400 for a binary working file, and when empty for an absent one. */
export interface ResolveConflictReq {
  path: string;
  content: string;
  side?: 'ours' | 'theirs' | 'keep' | 'delete';
  /** `worktree_fingerprint` from `GET /conflict`: refuses (409) a file rewritten since. */
  expected_fingerprint?: string;
  /** `side:"keep"` of a file that still holds `<<<<<<<`/`>>>>>>>` lines on purpose. */
  allow_markers?: boolean;
}

/** `GET /repos/{id}/head/remotes` — remote-tracking refs containing HEAD. */
export interface HeadRemotesResp {
  remotes: string[];
}

/** `POST /repos/{id}/merge/commit` */
export interface MergeCommitReq {
  message: string | null;
}

export type PrState = 'open' | 'merged' | 'declined' | 'all';

export interface PrSummary {
  number: number;
  title: string;
  author: string;
  state: PrState;
  source_branch: string;
  target_branch: string;
  updated_at: string;
  /** When the PR was opened (omitted when the provider doesn't say). */
  created_at?: string | null;
  url: string;
  draft?: boolean | null;
  ci_status?: string | null;
  labels?: string[];
  /** Create-response only: e.g. a reviewer request that failed after the PR
   *  was opened. Empty/omitted everywhere else. */
  reviewer_warnings?: string[];
  /** Source-branch head commit as the provider reports it (Bitbucket
   *  abbreviates). Opaque — pass back as the PR diff's `rev=`. */
  head_sha?: string | null;
  /** The PR's author is the forge account the request was made with (stable
   *  user id match; false when that identity couldn't be looked up).
   *  Optional: an older daemon omits it — read as `?? false`, then fall back
   *  to matching `author` against the account handles. */
  is_mine?: boolean;
  /** The PR asks that same account for a review it has not given yet (the
   *  PR list's "Needs you"). Optional: an older daemon omits it. */
  asks_me?: boolean;
  /** The review verdict (omitted when nobody is asked and nobody reviewed;
   *  GitLab and older daemons omit it). */
  review?: PrReviewSummary | null;
}

/** Changes requested beats approvals, approvals beat a pending request. */
export interface PrReviewSummary {
  status: 'approved' | 'changes_requested' | 'waiting';
  /** Reviewers whose latest verdict approves. */
  approvals: number;
}

/** `GET /repos/{id}/prs?state=&page=&per_page=[&review=me]` — one page.
 *  `has_more` is the provider's own next-page signal; `page`/`per_page` echo
 *  the clamped request (`per_page` 1..=100, `page` 1..=10000). `review=me`
 *  lists only OPEN PRs that ask the caller's forge account for a review
 *  (`state` is then ignored; a GitHub page may hold fewer rows). */
export interface PrListResp {
  items: PrSummary[];
  has_more: boolean;
  page: number;
  per_page: number;
}

export interface PrComment {
  id: string;
  author: string;
  body: string;
  path: string | null;
  line: number | null;
  created_at: string;
  replies: PrComment[];
  /** Thread resolution status (thread heads only; replies stay false). */
  resolved: boolean;
  /** Id for the resolve/unresolve endpoint (thread heads only) — Bitbucket
   *  comment id, GitLab discussion id, GitHub GraphQL reviewThread node id. */
  thread_id?: string | null;
  /** Diff side `line` counts on: `old` = a deleted line (old number); absent
   *  or `new` = the head side. The UI renders the comment under one row. */
  side?: PrCommentSide | null;
  /** The forge no longer maps the comment onto the current diff; `line` is
   *  the original line. Rendered under "File comments" with a chip. */
  outdated?: boolean;
  /** Written by the forge account Otto uses (stable-id match): it may be
   *  edited/deleted via `PATCH`/`DELETE …/comments/{id}`. Optional: an older
   *  daemon omits it. Always false on a GitHub review summary. */
  can_edit?: boolean;
  /** A GitHub review's summary body shown as a general comment (`id` is
   *  `review-<id>`): `approved` | `changes_requested` | `commented` |
   *  `dismissed`. A reply to it is posted as a quoting comment. */
  review_state?: PrReviewState | null;
  /** The comment this reply answers when the forge nests replies (Bitbucket
   *  chains are flattened under their root). Absent on thread heads. */
  in_reply_to?: string | null;
  /** Emoji reactions on this comment (GitHub, GitLab). Absent when the forge
   *  has none (Bitbucket Cloud) or an older daemon. */
  reactions?: PrReaction[];
  /** The reaction routes accept this comment: false on Bitbucket and on a
   *  GitHub review summary (`review-<id>`). Absent from an older daemon. */
  can_react?: boolean;
}

/** `PUT|DELETE /repos/{id}/prs/{number}/comments/{cid}/reactions/{key}`. */
export type ReactionKey = 'thumbs_up' | 'thumbs_down' | 'laugh' | 'hooray' | 'confused' | 'heart' | 'rocket' | 'eyes';

/** One reaction on a comment: how many, and whether one of them is yours. */
export interface PrReaction {
  key: ReactionKey;
  count: number;
  me: boolean;
}

/** One forge merge precondition (Bitbucket merge checks, GitHub branch rules). */
export interface PrMergeCheck {
  key: string;
  label: string;
  passed: boolean;
  detail?: string | null;
}

/** Verdict of the GitHub review a summary comment came from. */
export type PrReviewState = 'approved' | 'changes_requested' | 'commented' | 'dismissed';

/** Side of a unified diff an inline PR comment anchors to. */
export type PrCommentSide = 'old' | 'new';

/** A PR reviewer with approval state; avatar/timestamp are best-effort. */
export interface PrReviewer {
  name: string;
  approved: boolean;
  /** Current opinion is "changes requested" (GitHub, Bitbucket; always false on GitLab). */
  changes_requested: boolean;
  avatar_url: string | null;
  reviewed_at: string | null;
  /** This reviewer is the forge account the request was made with (stable
   *  user id match — Bitbucket names reviewers by display name, which never
   *  matches an email username). Optional: an older daemon omits it. */
  is_me?: boolean;
}

export type PrDetail = PrSummary & {
  description_md: string;
  comments: PrComment[];
  /** Approver display names (back-compat; prefer `reviewers`). */
  approved_by: string[];
  reviewers: PrReviewer[];
  mergeable: boolean | null;
  /** False when the forge has no reactions API (Bitbucket Cloud). Absent from
   *  an older daemon, which has no reaction routes: no controls then. */
  reactions_supported?: boolean;
  /** The forge's own merge preconditions, when it reports them. */
  merge_checks?: PrMergeCheck[] | null;
  /** Bitbucket tasks on the PR. */
  task_count?: { open: number; resolved: number } | null;
};

export interface CreatePrReq {
  title: string;
  description: string;
  source_branch: string;
  target_branch: string;
  /** Open as a draft (GitHub native flag; GitLab `Draft:` title prefix;
   *  Bitbucket Cloud draft field). Absent = ready for review. */
  draft?: boolean;
  /** Provider-native reviewer handles to request at creation. Failures surface
   *  in `PrSummary.reviewer_warnings`, never as a creation error. */
  reviewers?: string[];
}

export interface DraftPrReq {
  base: string;
  /** The PR's Source branch. When set the draft describes
   *  `merge-base(base, head)..head` and `DraftPrResp.source_branch` echoes it;
   *  absent ⇒ committed changes on the checked-out branch. */
  head?: string;
  provider?: 'claude' | 'codex';
  expected_head_sha?: string;
  included_paths?: string[];
  omitted_paths?: string[];
}

export interface DraftPrResp {
  included_paths?: string[];
  omitted_paths?: string[];
  pinned_head_sha?: string;
  title: string;
  description: string;
  source_branch: string;
  target_branch: string;
  /** Always absent since 0.5.1 (the daemon skips `None`): drafts run headless, not as a session. */
  session_id?: Id;
}

export interface DraftCommitMessageReq {
  /** Answer as NDJSON {@link DraftCommitStreamLine}s while the model writes. */
  stream?: boolean;
}

export interface DraftCommitMessageResp {
  message: string;
  /** True when drafted from the staged diff; false when it fell back to the working diff. */
  from_staged: boolean;
  /** Always null since 0.5.1: drafts run headless, not as a session. */
  session_id?: Id | null;
}

/** One line of a streamed commit draft: text as it is written, then the draft or why it failed. */
export type DraftCommitStreamLine = { delta: string } | { done: DraftCommitMessageResp } | { error: string };

export interface UpdatePrReq {
  title?: string | null;
  description?: string | null;
}

export interface NewPrCommentReq {
  body: string;
  path?: string | null;
  line?: number | null;
  in_reply_to?: string | null;
  /** Diff side `line` counts on (default `new`); a deleted line sends `old`
   *  with its OLD number. */
  side?: PrCommentSide | null;
  /** The anchored row's old number when it has one (GitLab needs both
   *  numbers for an unchanged context line). */
  old_line?: number | null;
  /** Head sha of the diff the reviewer saw (anchors the comment; GitHub
   *  skips a PR round-trip). */
  commit_id?: string | null;
  /** A renamed file's origin path (default `path`; GitLab needs it). */
  old_path?: string | null;
}

/** Body for PATCH /repos/{id}/prs/{number}/comments/{cid} — `{cid}` is the
 *  `PrComment.id`. Answers the updated `PrComment`. */
export interface EditPrCommentReq {
  body: string;
}

/** Body for PUT /repos/{id}/prs/{number}/reviewers → 204. Names as the
 *  collaborator typeahead / `PrReviewer.name` show them; a name on both sides,
 *  an empty edit or more than 30 names is a 400, a name the forge can't
 *  resolve a 409 (Bitbucket, GitLab: before anything is written). */
export interface EditPrReviewersReq {
  add?: string[];
  remove?: string[];
}

/** Body for POST /repos/{id}/prs/{number}/comments/{cid}/resolve — `{cid}` is
 *  `PrComment.thread_id`; `resolved: false` reopens the thread. */
export interface ResolvePrThreadReq {
  resolved: boolean;
}

export type MergeStrategy = 'merge' | 'squash' | 'rebase';

export interface MergePrReq {
  strategy: MergeStrategy;
  /** Ask the provider to delete the PR's source branch as part of the merge. */
  delete_source_branch?: boolean;
  /** The `PrSummary.head_sha` the user reviewed. A PR whose head moved since
   *  is refused with 409 "PR changed — re-check" instead of merging. */
  expected_head_sha?: string | null;
}

/** `POST /repos/{id}/branch/delete` body. */
export interface DeleteBranchReq {
  name: string;
  /** Also delete the branch on `remote_name` (default `origin`). */
  remote?: boolean;
  /** Delete the local branch (default true); `false` = remote-only. */
  local?: boolean;
  /** `-D` instead of the safe `-d` — only after the user's explicit confirm. */
  force?: boolean;
  /** Which remote a `remote:true` delete targets (default `origin`). A
   *  remote-ref row like `upstream/x` must send `remote_name: 'upstream'`. */
  remote_name?: string;
}

/** One CI check / job / commit-status row behind the PR's aggregate status
 *  (GET /repos/{id}/prs/{number}/checks). */
export interface PrCheck {
  name: string;
  state: 'success' | 'failure' | 'pending' | 'skipped' | 'neutral';
  url?: string | null;
  started_at?: string | null;
  completed_at?: string | null;
}

export interface PrChecksResp {
  /** `state`: 'success' | 'failure' | 'pending' | 'none' (no CI) | 'unknown' (the forge could not be read). */
  ci: { state: string; total: number; passed: number; failed: number; url: string | null };
  checks: PrCheck[];
}

/** GET /repos/{id}/prs/{number}/readiness — PR-keyed twin of
 *  /reviews/{id}/merge-readiness. `review` is null when no review ever ran;
 *  `unpushed`/`branch_freshness` come from the local checkout. */
export interface PrReadiness {
  ci_status: string;
  approvals: number;
  mergeable: boolean | null;
  conflicts: boolean;
  review: {
    review_id: string;
    unresolved_total: number;
    unresolved_blocker_count: number;
    total_findings: number;
  } | null;
  unpushed: number | null;
  branch_freshness: 'fresh' | 'behind' | 'unknown';
}

export interface Problem {
  /** A 502 credential_store_locked means an authorized operation needs
   * Keychain interaction. A missing grant still returns 403 or 404. */
  code: string;
  message: string;
}

export interface PrCommit {
  sha: string;
  short_sha: string;
  author: string;
  date: string;
  subject: string;
}

export interface RequestChangesReq {
  body?: string | null;
}
