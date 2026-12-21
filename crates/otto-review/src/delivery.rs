//! Posting stored review comments to their PR — the approve route's core,
//! batch preview & submission with partial-delivery reconciliation, and the
//! shared helper for the workflow `post_review_comments` node (DR-004).
//!
//! Guarantees (OT-15.26):
//! - Inline comment requests preserve `commit_id` (reviewed head SHA), `side`
//!   (`Old`/LEFT for deletions, `New`/RIGHT for additions/context), `old_line`,
//!   and `old_path` — supporting a deletion and an addition on the same file.
//! - Rejected inline anchors NEVER silently degrade to a general PR comment
//!   without explicit confirmation (`allow_general_fallback: true`).
//! - Moved-head conflicts and missing diff lines are explicitly classified as
//!   outdated (`outdated: true` / `OutdatedNeedsReanchor`) so they can be
//!   re-anchored rather than mis-anchored or silently degraded.
//! - Per-comment delivery receipts (`external_id`, `thread_id`, anchor) are
//!   persisted immediately as acknowledgements arrive; retries reconcile
//!   against live PR threads idempotently so only missing comments are retried
//!   and remaining drafts are preserved across interruptions.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use otto_core::api::{DiffResp, FileDiff, LineOrigin, PrComment, PrCommentSide};
use serde::{Deserialize, Serialize};

use crate::engine::{append_to_review_file, general_comment_body, inline_anchor_rejected};
use crate::pipeline::ReviewData;
use otto_core::api::NewPrCommentReq;
use otto_core::domain::{CommentState, Repo, Review, ReviewComment, User};
use otto_core::{Error, Id, Result};
use otto_state::GitStore;
use std::future::Future;

/// The provider and remote resolved for the requesting user and the review's repository.
pub type AuthorizedProvider = (Arc<dyn otto_git::GitProvider>, otto_git::RemoteRef);

/// The host authorizes use of the repository's bound account for every resolution.
/// Keep that check on the same paths as the live preflight and the actual write.
pub trait DeliveryCtx: ReviewData + Clone + Send + 'static {
    fn review_git_store(&self) -> &GitStore;
    fn resolve_review_provider(
        &self,
        user: &User,
        repo: &Repo,
    ) -> impl Future<Output = Result<AuthorizedProvider>> + Send;
    fn queue_review_learning(&self, workspace_id: &Id, comment: &ReviewComment);
}

/// Explicit anchor fields a caller may supply (e.g. from a diff preview or
/// re-anchor action) to override or disambiguate a stored comment's anchor.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentAnchorOverride {
    /// Override line number (e.g. when re-anchoring an outdated comment).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// Diff side `line` counts on (`old` = LEFT/deleted, `new` = RIGHT/added/context).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<PrCommentSide>,
    /// Old line number on unchanged context lines (GitLab requires both) or deletions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_line: Option<u32>,
    /// Origin path for renamed files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// Reviewed head commit SHA to anchor against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_id: Option<String>,
}

/// Resolved inline anchor used for previewing and posting a review comment.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentAnchor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<PrCommentSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_id: Option<String>,
    /// True when the line is absent from the diff or the PR head moved past
    /// `commit_id`, requiring explicit re-anchoring before posting inline.
    #[serde(default)]
    pub outdated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outdated_reason: Option<String>,
}

/// Options controlling how a review comment is posted.
#[derive(Debug, Clone, Default)]
pub struct PostOptions {
    pub anchor: CommentAnchorOverride,
    /// Explicit user confirmation to fall back to a general PR comment when the
    /// forge rejects an inline anchor. Defaults to `false` (fail closed).
    pub allow_general_fallback: bool,
    /// Check live PR threads before posting an unposted retry so an already-
    /// delivered thread is reconciled instead of duplicated.
    pub reconcile: bool,
}

/// Classification of a forge post failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PostFailureKind {
    /// Forge rejected the inline anchor and `allow_general_fallback` was false.
    NeedsFallbackConfirmation,
    /// PR head moved past reviewed `commit_id` or line is outdated on the diff.
    OutdatedAnchor,
    /// Auth, network, 5xx, or other non-anchor forge failure.
    ForgeError,
}

/// Detailed failure from posting one review comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostFailure {
    pub kind: PostFailureKind,
    pub message: String,
    pub anchor: Box<CommentAnchor>,
}

/// Acknowledgement receipt recorded immediately after a comment is posted or
/// reconciled against an existing PR thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostReceipt {
    pub comment_id: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub posted_as_general_fallback: bool,
    #[serde(default)]
    pub matched_existing: bool,
    pub anchor: CommentAnchor,
}

/// Durable per-comment delivery receipt stored under `review_post_receipts:{review_id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredDeliveryReceipt {
    pub external_id: Option<String>,
    pub thread_id: Option<String>,
    pub anchor: CommentAnchor,
    #[serde(default)]
    pub posted_as_general_fallback: bool,
    #[serde(default)]
    pub matched_existing: bool,
    pub posted_at: String,
}

/// What [`post_one`] / [`post_one_with_options`] did with a comment.
pub enum PostOutcome {
    /// This call put it on the PR (or reconciled an existing PR thread).
    Posted(ReviewComment, PostReceipt),
    /// Already on the PR (an earlier run, a concurrent request holding the
    /// claim): never re-posted.
    AlreadyPosted(ReviewComment, Option<StoredDeliveryReceipt>),
    /// A person declined it: not posted.
    Declined,
    /// The forge rejected the inline anchor and `allow_general_fallback` was
    /// false; comment stays unposted until confirmed or re-anchored.
    NeedsFallbackConfirmation {
        comment: ReviewComment,
        anchor: CommentAnchor,
        reason: String,
    },
    /// The PR head moved past the reviewed commit or the line is outdated;
    /// comment stays unposted for re-anchoring.
    OutdatedNeedsReanchor {
        comment: ReviewComment,
        anchor: CommentAnchor,
        reason: String,
    },
    /// The forge refused it (auth, network, 5xx): its error text. The comment
    /// is Approved and unposted (claim released), so a later call can retry.
    Failed(ReviewComment, String),
}

/// One comment item in a batch preview or batch submit request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchCommentItemReq {
    pub comment_id: Id,
    #[serde(flatten)]
    pub anchor: CommentAnchorOverride,
    /// Per-item confirmation to fall back to a general PR comment on anchor rejection.
    #[serde(default)]
    pub allow_general_fallback: bool,
}

/// Request payload for [`preview_batch_post`] and [`post_batch`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BatchPostReq {
    pub items: Vec<BatchCommentItemReq>,
    /// Batch-level confirmation to fall back to general PR comments on anchor rejection.
    #[serde(default)]
    pub allow_general_fallback: bool,
}

/// Status of one comment in a pre-submit preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewCommentStatus {
    Ready,
    AlreadyPosted,
    MatchedExistingThread,
    OutdatedNeedsReanchor,
    Declined,
}

/// Preview entry for one draft comment before submitting a batch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreviewCommentItem {
    pub comment_id: Id,
    pub path: Option<String>,
    pub line: Option<u32>,
    pub body: String,
    pub anchor: CommentAnchor,
    pub status: PreviewCommentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
}

/// Result of [`preview_batch_post`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchPostPreview {
    pub review_id: Id,
    pub pr_number: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_head_sha: Option<String>,
    pub head_moved: bool,
    pub items: Vec<PreviewCommentItem>,
}

/// Outcome of one item in [`post_batch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchCommentOutcomeKind {
    Posted,
    MatchedExisting,
    AlreadyPosted,
    OutdatedNeedsReanchor,
    NeedsFallbackConfirmation,
    Declined,
    RemainingDraft,
    Failed,
}

/// Per-comment result row inside [`BatchPostReport`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchCommentResult {
    pub comment_id: Id,
    pub state: CommentState,
    pub posted: bool,
    pub outcome: BatchCommentOutcomeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    pub anchor: CommentAnchor,
    #[serde(default)]
    pub posted_as_general_fallback: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Result of [`post_batch`] including partial-delivery & interruption counts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchPostReport {
    pub review_id: Id,
    pub pr_number: u64,
    pub interrupted: bool,
    pub acknowledged: usize,
    pub matched_existing: usize,
    pub already_posted: usize,
    pub remaining_drafts: usize,
    pub outdated: usize,
    pub needs_fallback_confirmation: usize,
    pub failed: usize,
    pub items: Vec<BatchCommentResult>,
}

// ---------------------------------------------------------------------------
// Anchor resolution, outdated detection & delivery receipt persistence
// ---------------------------------------------------------------------------

fn sha_matches_any(a: &str, b: &str) -> bool {
    otto_git::causal_diff::sha_matches(a, b) || otto_git::causal_diff::sha_matches(b, a)
}

fn short_sha(s: &str) -> &str {
    s.get(..12).unwrap_or(s)
}

fn receipts_key(review_id: &str) -> String {
    format!("review_post_receipts:{review_id}")
}

/// Load all persisted delivery receipts for `review_id`.
pub async fn load_delivery_receipts(
    ctx: &impl ReviewData,
    review_id: &str,
) -> BTreeMap<String, StoredDeliveryReceipt> {
    let settings = ctx.review_settings();
    match settings.get(&receipts_key(review_id)).await {
        Ok(Some(v)) => serde_json::from_value(v).unwrap_or_default(),
        _ => BTreeMap::new(),
    }
}

/// Persist one comment's delivery receipt immediately on acknowledgement.
pub async fn record_delivery_receipt(
    ctx: &impl ReviewData,
    review_id: &str,
    receipt: &PostReceipt,
) -> Result<()> {
    let mut map = load_delivery_receipts(ctx, review_id).await;
    map.insert(
        receipt.comment_id.clone(),
        StoredDeliveryReceipt {
            external_id: receipt.external_id.clone(),
            thread_id: receipt.thread_id.clone(),
            anchor: receipt.anchor.clone(),
            posted_as_general_fallback: receipt.posted_as_general_fallback,
            matched_existing: receipt.matched_existing,
            posted_at: chrono::Utc::now().to_rfc3339(),
        },
    );
    let settings = ctx.review_settings();
    let val = serde_json::to_value(&map)
        .map_err(|e| Error::Internal(format!("serialize receipts: {e}")))?;
    settings.put(&receipts_key(review_id), &val).await?;
    Ok(())
}

/// True when `e` is a moved-head conflict (`check_head` / GitHub 409 head
/// modified / GitLab SHA mismatch). A moved head MUST be treated as outdated
/// for re-anchoring and NEVER silently degraded to a general PR comment.
pub fn is_head_moved_conflict(e: &Error) -> bool {
    match e {
        Error::Conflict(m) => {
            m.contains("PR changed")
                || m.contains("Head branch was modified")
                || m.contains("SHA does not match")
        }
        _ => false,
    }
}

/// Resolve the reviewed head commit SHA recorded on `review`
/// (`review_run_context.head_sha`, falling back to `scope_plan.head_sha`).
pub async fn resolve_review_head_sha(ctx: &impl ReviewData, review: &Review) -> Option<String> {
    if let Ok(Some(rc)) = ctx.review_runs().get_run_context(&review.id).await {
        if let Some(sha) = rc
            .head_sha
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(sha.to_string());
        }
    }
    review
        .scope_plan
        .as_ref()
        .map(|p| p.head_sha.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

async fn load_parsed_review_diff(ctx: &impl ReviewData, review_id: &Id) -> Option<DiffResp> {
    let text = ctx.review_runs().get_diff(review_id).await.ok().flatten()?;
    if text.trim().is_empty() {
        return None;
    }
    Some(otto_git::parse::parse_diff(&text))
}

fn find_file_diff<'a>(diff: &'a DiffResp, path: &str) -> Option<&'a FileDiff> {
    diff.files
        .iter()
        .find(|f| f.path == path || f.old_path.as_deref() == Some(path))
}

/// Check whether `(side, line)` exists in `file_diff`'s hunks, returning
/// `(found, context_old_line)`.
fn locate_in_file_diff(
    file_diff: &FileDiff,
    side: PrCommentSide,
    line: u32,
) -> (bool, Option<u32>) {
    for h in &file_diff.hunks {
        for dl in &h.lines {
            match side {
                PrCommentSide::Old => {
                    if matches!(dl.origin, LineOrigin::Del | LineOrigin::Context)
                        && dl.old_line == Some(line)
                    {
                        return (true, Some(line));
                    }
                }
                PrCommentSide::New => {
                    if matches!(dl.origin, LineOrigin::Add | LineOrigin::Context)
                        && dl.new_line == Some(line)
                    {
                        let old = if dl.origin == LineOrigin::Context {
                            dl.old_line
                        } else {
                            None
                        };
                        return (true, old);
                    }
                }
            }
        }
    }
    (false, None)
}

/// Resolve a comment's complete inline anchor (`path`, `line`, `side`,
/// `old_line`, `old_path`, `commit_id`, and `outdated` status) from explicit
/// overrides, the stored reviewed diff, and optional live PR head/diff.
///
/// Supports previewing and posting both a deletion (`Old`/LEFT) and an addition
/// (`New`/RIGHT) on the same file (even on the same line number!).
pub fn resolve_comment_anchor(
    comment: &ReviewComment,
    override_: &CommentAnchorOverride,
    reviewed_diff: Option<&DiffResp>,
    live_diff: Option<&DiffResp>,
    reviewed_head_sha: Option<&str>,
    live_head_sha: Option<&str>,
) -> CommentAnchor {
    let commit_id = override_
        .commit_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| reviewed_head_sha.map(str::trim).filter(|s| !s.is_empty()))
        .map(str::to_string);

    let Some(path) = comment.path.clone() else {
        return CommentAnchor {
            path: None,
            line: None,
            side: None,
            old_line: None,
            old_path: None,
            commit_id,
            outdated: false,
            outdated_reason: None,
        };
    };

    let line = override_.line.or(comment.line);
    let rev_file = reviewed_diff.and_then(|d| find_file_diff(d, &path));
    let old_path = override_
        .old_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            rev_file.and_then(|f| {
                f.old_path
                    .as_deref()
                    .filter(|op| *op != f.path.as_str())
                    .map(str::to_string)
            })
        });

    let Some(line_no) = line else {
        return CommentAnchor {
            path: Some(path),
            line: None,
            side: override_.side,
            old_line: override_.old_line,
            old_path,
            commit_id,
            outdated: false,
            outdated_reason: None,
        };
    };

    // Determine side & old_line: explicit override wins; otherwise inspect the
    // reviewed diff so deleted-only lines auto-select `Old` (LEFT) and context
    // lines populate `old_line` for GitLab.
    let (side, old_line, in_reviewed_diff) = match override_.side {
        Some(explicit_side) => {
            if let Some(fd) = rev_file.filter(|f| !f.hunks.is_empty()) {
                let (found, derived_old) = locate_in_file_diff(fd, explicit_side, line_no);
                let ol = match explicit_side {
                    PrCommentSide::Old => override_.old_line.or(Some(line_no)),
                    PrCommentSide::New => override_.old_line.or(derived_old),
                };
                (Some(explicit_side), ol, Some(found))
            } else {
                let ol = match explicit_side {
                    PrCommentSide::Old => override_.old_line.or(Some(line_no)),
                    PrCommentSide::New => override_.old_line,
                };
                (Some(explicit_side), ol, None)
            }
        }
        None => {
            if let Some(fd) = rev_file.filter(|f| !f.hunks.is_empty()) {
                let (found_new, ctx_old) = locate_in_file_diff(fd, PrCommentSide::New, line_no);
                if found_new {
                    (
                        Some(PrCommentSide::New),
                        override_.old_line.or(ctx_old),
                        Some(true),
                    )
                } else {
                    let (found_old, _) = locate_in_file_diff(fd, PrCommentSide::Old, line_no);
                    if found_old {
                        (
                            Some(PrCommentSide::Old),
                            override_.old_line.or(Some(line_no)),
                            Some(true),
                        )
                    } else {
                        (Some(PrCommentSide::New), override_.old_line, Some(false))
                    }
                }
            } else {
                (Some(PrCommentSide::New), override_.old_line, None)
            }
        }
    };

    let effective_side = side.unwrap_or(PrCommentSide::New);
    let mut outdated = false;
    let mut outdated_reason: Option<String> = None;

    if in_reviewed_diff == Some(false) {
        outdated = true;
        outdated_reason = Some(format!(
            "{} line {line_no} is not in the reviewed diff for `{path}` — re-anchor required",
            match effective_side {
                PrCommentSide::Old => "deleted/old",
                PrCommentSide::New => "new",
            }
        ));
    }

    // Check against live PR head / live diff (detects lines invalidated by pushes).
    let head_moved = match (
        commit_id.as_deref(),
        live_head_sha.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(rev_sha), Some(live_sha)) => !sha_matches_any(rev_sha, live_sha),
        _ => false,
    };

    if !outdated {
        if let Some(ld) = live_diff {
            match find_file_diff(ld, &path) {
                Some(fd) if !fd.hunks.is_empty() => {
                    let (found_live, _) = locate_in_file_diff(fd, effective_side, line_no);
                    if !found_live {
                        outdated = true;
                        outdated_reason = Some(format!(
                            "line {line_no} ({}) is no longer present in the current PR diff for `{path}` — re-anchor required",
                            match effective_side {
                                PrCommentSide::Old => "LEFT/old",
                                PrCommentSide::New => "RIGHT/new",
                            }
                        ));
                    }
                }
                None if !ld.files.is_empty() => {
                    outdated = true;
                    outdated_reason = Some(format!(
                        "`{path}` is no longer in the current PR diff — re-anchor required"
                    ));
                }
                _ => {}
            }
        } else if head_moved {
            outdated = true;
            outdated_reason = Some(format!(
                "PR head moved from {} to {} — re-anchor `{path}:{line_no}` before posting",
                short_sha(commit_id.as_deref().unwrap_or("")),
                short_sha(live_head_sha.unwrap_or("")),
            ));
        }
    }

    CommentAnchor {
        path: Some(path),
        line: Some(line_no),
        side,
        old_line,
        old_path,
        commit_id,
        outdated,
        outdated_reason,
    }
}

/// Match a stored review comment against live PR threads idempotently.
///
/// Matching is **side-aware**: a deletion (`Old`/LEFT) and an addition
/// (`New`/RIGHT) on the same file and line number never falsely collide.
pub fn match_existing_thread<'a>(
    comment: &ReviewComment,
    anchor: &CommentAnchor,
    existing: &'a [PrComment],
    receipt: Option<&StoredDeliveryReceipt>,
) -> Option<&'a PrComment> {
    // 1. Exact receipt external_id / thread_id match.
    if let Some(rec) = receipt {
        if let Some(found) = existing.iter().find(|root| {
            rec.external_id
                .as_deref()
                .is_some_and(|eid| !eid.is_empty() && root.id == eid)
                || rec.thread_id.as_deref().is_some_and(|tid| {
                    !tid.is_empty() && (root.thread_id.as_deref() == Some(tid) || root.id == tid)
                })
        }) {
            return Some(found);
        }
    }

    // Content alone cannot establish who posted it. The forge sets can_edit
    // only for a stable account-id match. Keep exact receipt identity above.
    let owned = || existing.iter().filter(|root| root.can_edit);
    let want_body = comment.body.trim();
    let fallback_body = general_comment_body(comment);
    let fallback_trimmed = fallback_body.trim();

    // 2. Inline anchor + side + exact line + body match (unambiguous, non-outdated).
    //    An outdated thread (e.g. on line 8 in the same file with identical text)
    //    MUST NOT bypass line equality or match an unposted draft at line 42
    //    without explicit receipt identity — keep it pending for re-anchoring
    //    (OT-15.26).
    if let Some(ref path) = anchor.path {
        let mut inline_matches = owned().filter(|root| {
            if root.outdated {
                return false;
            }
            let path_matches = root.path.as_deref() == Some(path.as_str())
                || anchor
                    .old_path
                    .as_deref()
                    .is_some_and(|op| root.path.as_deref() == Some(op));
            if !path_matches {
                return false;
            }
            // Side must match for deletions vs additions on the same line:
            // an inline forge comment without `side: Old` is on the RIGHT/new
            // side and MUST NEVER match a deletion (`PrCommentSide::Old`).
            match (root.side, anchor.side) {
                (Some(rs), Some(as_)) if rs != as_ => return false,
                (None, Some(PrCommentSide::Old)) => return false,
                _ => {}
            }
            root.line == anchor.line && root.body.trim() == want_body
        });
        if let Some(first) = inline_matches.next() {
            // Only match when unambiguous (exactly one live thread matches).
            if inline_matches.next().is_none() {
                return Some(first);
            }
            return None;
        }

        // 3. Confirmed general-fallback comment match (body cites `path:line`).
        let mut fb_matches =
            owned().filter(|root| root.path.is_none() && root.body.trim() == fallback_trimmed);
        if let Some(first) = fb_matches.next() {
            if fb_matches.next().is_none() {
                return Some(first);
            }
        }
        return None;
    }

    // 4. General comment match (unambiguous).
    let mut gen_matches =
        owned().filter(|root| root.path.is_none() && root.body.trim() == want_body);
    let first = gen_matches.next()?;
    gen_matches.next().is_none().then_some(first)
}

fn build_inline_comment_req(comment: &ReviewComment, anchor: &CommentAnchor) -> NewPrCommentReq {
    NewPrCommentReq {
        body: comment.body.clone(),
        path: anchor.path.clone(),
        line: anchor.line,
        in_reply_to: None,
        side: anchor.side,
        old_line: anchor.old_line,
        commit_id: anchor.commit_id.clone(),
        old_path: anchor.old_path.clone(),
    }
}

// ---------------------------------------------------------------------------
// Single-comment posting (approve route + workflow post_review_comments)
// ---------------------------------------------------------------------------

/// Approve comment `comment_id` and post it to PR `pr_number` **at most once**.
/// Wrapper around [`post_one_with_options`] using default options
/// (`allow_general_fallback: false`, `reconcile: false`).
pub async fn post_one(
    ctx: &impl DeliveryCtx,
    user: &User,
    comment_id: &Id,
    pr_number: u64,
    record_learning: bool,
) -> Result<PostOutcome> {
    post_one_with_options(
        ctx,
        user,
        comment_id,
        pr_number,
        record_learning,
        &PostOptions::default(),
    )
    .await
}

/// Approve and post one comment with explicit anchor overrides, reconciliation,
/// and general-comment fallback confirmation (`opts.allow_general_fallback`).
pub async fn post_one_with_options(
    ctx: &impl DeliveryCtx,
    user: &User,
    comment_id: &Id,
    pr_number: u64,
    record_learning: bool,
    opts: &PostOptions,
) -> Result<PostOutcome> {
    let comment = ctx.review_runs().get_comment(comment_id).await?;
    if comment.state == CommentState::Declined {
        return Ok(PostOutcome::Declined);
    }
    let review = ctx.review_runs().get_review(&comment.review_id).await?;
    let repo = ctx.review_git_store().get_repo(&review.repo_id).await?;
    let receipts = load_delivery_receipts(ctx, &review.id).await;

    if comment.posted {
        let existing_receipt = receipts.get(comment_id).cloned();
        let updated = ctx
            .review_runs()
            .set_comment_state(comment_id, CommentState::Approved, true)
            .await?;
        if record_learning {
            ctx.queue_review_learning(&repo.workspace_id, &updated);
        }
        return Ok(PostOutcome::AlreadyPosted(updated, existing_receipt));
    }

    let reviewed_diff = load_parsed_review_diff(ctx, &review.id).await;
    let reviewed_head_sha = resolve_review_head_sha(ctx, &review).await;
    let anchor = resolve_comment_anchor(
        &comment,
        &opts.anchor,
        reviewed_diff.as_ref(),
        None,
        reviewed_head_sha.as_deref(),
        None,
    );

    // Optional live-PR reconciliation (e.g. retrying after an earlier failure/interrupt).
    if opts.reconcile {
        if let Ok((provider, remote)) = ctx.resolve_review_provider(user, &repo).await {
            if let Ok(pr) = provider.get_pr(&remote, pr_number).await {
                if let Some(matched) =
                    match_existing_thread(&comment, &anchor, &pr.comments, receipts.get(comment_id))
                {
                    if ctx.review_runs().claim_comment_post(comment_id).await? {
                        let receipt = PostReceipt {
                            comment_id: comment.id.clone(),
                            external_id: Some(matched.id.clone()),
                            thread_id: matched
                                .thread_id
                                .clone()
                                .or_else(|| Some(matched.id.clone())),
                            posted_as_general_fallback: matched.path.is_none()
                                && anchor.path.is_some(),
                            matched_existing: true,
                            anchor: anchor.clone(),
                        };
                        let _ = record_delivery_receipt(ctx, &review.id, &receipt).await;
                        let updated = ctx
                            .review_runs()
                            .set_comment_state(comment_id, CommentState::Approved, true)
                            .await?;
                        if record_learning {
                            ctx.queue_review_learning(&repo.workspace_id, &updated);
                        }
                        return Ok(PostOutcome::Posted(updated, receipt));
                    }
                    let updated = ctx.review_runs().get_comment(comment_id).await?;
                    return Ok(PostOutcome::AlreadyPosted(
                        updated,
                        receipts.get(comment_id).cloned(),
                    ));
                }
            }
        }
    }

    if !ctx.review_runs().claim_comment_post(comment_id).await? {
        let updated = ctx.review_runs().get_comment(comment_id).await?;
        return Ok(PostOutcome::AlreadyPosted(
            updated,
            receipts.get(comment_id).cloned(),
        ));
    }
    if ctx.review_runs().get_comment(comment_id).await?.state == CommentState::Declined {
        ctx.review_runs().release_comment_post(comment_id).await?;
        return Ok(PostOutcome::Declined);
    }

    let sent = post_review_comment_with_options(
        ctx,
        user,
        &repo,
        pr_number,
        &comment,
        &anchor,
        opts.allow_general_fallback,
    )
    .await;

    match sent {
        Ok(receipt) => {
            if let Err(e) = record_delivery_receipt(ctx, &review.id, &receipt).await {
                tracing::warn!(comment = %comment_id, "failed to persist delivery receipt: {e}");
            }
            if record_learning {
                if let Err(e) = append_to_review_file(&repo.path, review.pr_number, &comment).await
                {
                    tracing::warn!(comment = %comment_id, "failed to append to review file: {e}");
                }
            }
            let updated = ctx
                .review_runs()
                .set_comment_state(comment_id, CommentState::Approved, true)
                .await?;
            if record_learning {
                ctx.queue_review_learning(&repo.workspace_id, &updated);
            }
            Ok(PostOutcome::Posted(updated, receipt))
        }
        Err(failure) => {
            let _ = ctx.review_runs().release_comment_post(comment_id).await;
            match failure.kind {
                PostFailureKind::NeedsFallbackConfirmation => {
                    let unchanged = ctx.review_runs().get_comment(comment_id).await?;
                    Ok(PostOutcome::NeedsFallbackConfirmation {
                        comment: unchanged,
                        anchor: *failure.anchor,
                        reason: failure.message,
                    })
                }
                PostFailureKind::OutdatedAnchor => {
                    let unchanged = ctx.review_runs().get_comment(comment_id).await?;
                    Ok(PostOutcome::OutdatedNeedsReanchor {
                        comment: unchanged,
                        anchor: *failure.anchor,
                        reason: failure.message,
                    })
                }
                PostFailureKind::ForgeError => {
                    let updated = ctx
                        .review_runs()
                        .set_comment_state(comment_id, CommentState::Approved, false)
                        .await?;
                    if record_learning {
                        ctx.queue_review_learning(&repo.workspace_id, &updated);
                    }
                    Ok(PostOutcome::Failed(updated, failure.message))
                }
            }
        }
    }
}

/// Post one review comment to its PR preserving `commit_id`, `side`, `old_line`,
/// and `old_path`. Shared with the workflow `post_review_comments` node (DR-004).
///
/// Never silently degrades a rejected inline anchor to a general PR comment.
pub async fn post_review_comment(
    ctx: &impl DeliveryCtx,
    user: &User,
    repo: &Repo,
    pr_number: u64,
    comment: &ReviewComment,
) -> std::result::Result<(), String> {
    let review = ctx.review_runs().get_review(&comment.review_id).await.ok();
    let reviewed_diff = load_parsed_review_diff(ctx, &comment.review_id).await;
    let reviewed_head_sha = match review.as_ref() {
        Some(r) => resolve_review_head_sha(ctx, r).await,
        None => None,
    };
    let anchor = resolve_comment_anchor(
        comment,
        &CommentAnchorOverride::default(),
        reviewed_diff.as_ref(),
        None,
        reviewed_head_sha.as_deref(),
        None,
    );
    post_review_comment_with_options(ctx, user, repo, pr_number, comment, &anchor, false)
        .await
        .map(|receipt| {
            let ctx = ctx.clone();
            let rid = comment.review_id.clone();
            otto_core::supervise::spawn_boxed(async move {
                let _ = record_delivery_receipt(&ctx, &rid, &receipt).await;
            });
        })
        .map_err(|f| f.message)
}

/// Core forge post for one comment with an already-resolved [`CommentAnchor`].
///
/// - Preserves `commit_id`, `side`, `old_line`, `old_path` on inline requests.
/// - Moved-head conflicts (`PR changed — re-check`) ALWAYS return
///   [`PostFailureKind::OutdatedAnchor`] and never fall back.
/// - Rejected inline anchors require `allow_general_fallback == true`; when
///   `false`, returns [`PostFailureKind::NeedsFallbackConfirmation`] without
///   posting any general comment.
pub async fn post_review_comment_with_options(
    ctx: &impl DeliveryCtx,
    user: &User,
    repo: &Repo,
    pr_number: u64,
    comment: &ReviewComment,
    anchor: &CommentAnchor,
    allow_general_fallback: bool,
) -> std::result::Result<PostReceipt, PostFailure> {
    let (provider, remote) = match ctx.resolve_review_provider(user, repo).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(comment = %comment.id, "failed to resolve provider for approve: {e}");
            return Err(PostFailure {
                kind: PostFailureKind::ForgeError,
                message: e.to_string(),
                anchor: Box::new(anchor.clone()),
            });
        }
    };
    post_via_provider(
        provider.as_ref(),
        &remote,
        pr_number,
        comment,
        anchor,
        allow_general_fallback,
    )
    .await
}

async fn post_via_provider(
    provider: &dyn otto_git::GitProvider,
    remote: &otto_git::RemoteRef,
    pr_number: u64,
    comment: &ReviewComment,
    anchor: &CommentAnchor,
    allow_general_fallback: bool,
) -> std::result::Result<PostReceipt, PostFailure> {
    let req = build_inline_comment_req(comment, anchor);
    let err = match provider.comment(remote, pr_number, &req).await {
        Ok(pc) => {
            return Ok(PostReceipt {
                comment_id: comment.id.clone(),
                external_id: Some(pc.id.clone()),
                thread_id: pc.thread_id.or(Some(pc.id)),
                posted_as_general_fallback: false,
                matched_existing: false,
                anchor: anchor.clone(),
            });
        }
        Err(e) => e,
    };

    // Moved PR head → outdated anchor (re-anchor required; NEVER fall back).
    if is_head_moved_conflict(&err) {
        let mut outdated_anchor = anchor.clone();
        outdated_anchor.outdated = true;
        outdated_anchor.outdated_reason = Some(err.to_string());
        tracing::info!(comment = %comment.id, "PR head moved ({err}); marking outdated for re-anchoring");
        return Err(PostFailure {
            kind: PostFailureKind::OutdatedAnchor,
            message: err.to_string(),
            anchor: Box::new(outdated_anchor),
        });
    }

    let inline = anchor.path.is_some() && anchor.line.is_some();
    if !(inline && inline_anchor_rejected(&err)) {
        tracing::warn!(comment = %comment.id, "failed to post comment to PR: {err}");
        return Err(PostFailure {
            kind: PostFailureKind::ForgeError,
            message: err.to_string(),
            anchor: Box::new(anchor.clone()),
        });
    }

    if !allow_general_fallback {
        let mut rejected_anchor = anchor.clone();
        rejected_anchor.outdated = true;
        rejected_anchor.outdated_reason = Some(format!(
            "inline anchor rejected ({err}) — re-anchor line or confirm general-comment fallback"
        ));
        tracing::info!(
            comment = %comment.id,
            "inline anchor rejected ({err}); requiring explicit confirmation before general-comment fallback"
        );
        return Err(PostFailure {
            kind: PostFailureKind::NeedsFallbackConfirmation,
            message: rejected_anchor
                .outdated_reason
                .clone()
                .unwrap_or_else(|| err.to_string()),
            anchor: Box::new(rejected_anchor),
        });
    }

    tracing::info!(
        comment = %comment.id,
        "inline anchor rejected ({err}); posting confirmed general-comment fallback"
    );
    let general = NewPrCommentReq {
        body: general_comment_body(comment),
        path: None,
        line: None,
        in_reply_to: None,
        side: None,
        old_line: None,
        commit_id: None,
        old_path: None,
    };
    match provider.comment(remote, pr_number, &general).await {
        Ok(pc) => Ok(PostReceipt {
            comment_id: comment.id.clone(),
            external_id: Some(pc.id.clone()),
            thread_id: pc.thread_id.or(Some(pc.id)),
            posted_as_general_fallback: true,
            matched_existing: false,
            anchor: anchor.clone(),
        }),
        Err(e) => {
            tracing::warn!(comment = %comment.id, "failed to post fallback comment to PR: {e}");
            Err(PostFailure {
                kind: PostFailureKind::ForgeError,
                message: e.to_string(),
                anchor: Box::new(anchor.clone()),
            })
        }
    }
}

// ---------------------------------------------------------------------------
// Batch preview & partial-delivery reconciliation
// ---------------------------------------------------------------------------

/// Resolve the whole request against the authorized review before doing
/// any provider I/O or claiming even the first comment in a mixed batch.
fn batch_comments<'a>(review: &'a Review, req: &BatchPostReq) -> Result<Vec<&'a ReviewComment>> {
    let by_id: BTreeMap<_, _> = review
        .comments
        .iter()
        .filter(|comment| comment.review_id == review.id)
        .map(|comment| (comment.id.as_str(), comment))
        .collect();
    req.items
        .iter()
        .map(|item| {
            by_id
                .get(item.comment_id.as_str())
                .copied()
                .ok_or_else(|| Error::NotFound("comment not found in this review".into()))
        })
        .collect()
}

/// Preview a batch of reviewed comments before posting them to the PR.
///
/// - Preserves deletion (`Old`/LEFT) and addition (`New`/RIGHT) anchors on the
///   same file as well as the reviewed commit SHA (`commit_id`).
/// - Reconciles against live PR threads (identifying already-delivered threads).
/// - Flags outdated lines explicitly (`OutdatedNeedsReanchor`) when the line is
///   missing from the diff or invalidated by a newer PR head.
pub async fn preview_batch_post(
    ctx: &impl DeliveryCtx,
    user: &User,
    review_id: &Id,
    pr_number_override: Option<u64>,
    req: &BatchPostReq,
) -> Result<BatchPostPreview> {
    let review = ctx.review_runs().get_review(review_id).await?;
    let comments = batch_comments(&review, req)?;
    let repo = ctx.review_git_store().get_repo(&review.repo_id).await?;
    let pr_number = pr_number_override.unwrap_or(review.pr_number);
    let reviewed_diff = load_parsed_review_diff(ctx, review_id).await;
    let reviewed_head_sha = resolve_review_head_sha(ctx, &review).await;
    let receipts = load_delivery_receipts(ctx, review_id).await;

    let (live_pr, live_diff) = match ctx.resolve_review_provider(user, &repo).await {
        Ok((provider, remote)) => {
            let pr = provider.get_pr(&remote, pr_number).await.ok();
            let diff = provider.get_pr_diff(&remote, pr_number).await.ok();
            (pr, diff)
        }
        Err(_) => (None, None),
    };
    let live_head_sha = live_pr
        .as_ref()
        .and_then(|p| p.summary.head_sha.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let head_moved = match (reviewed_head_sha.as_deref(), live_head_sha.as_deref()) {
        (Some(rev), Some(live)) => !sha_matches_any(rev, live),
        _ => false,
    };
    let existing = live_pr.as_ref().map_or(&[][..], |p| p.comments.as_slice());

    let mut items = Vec::with_capacity(req.items.len());
    for (item, comment) in req.items.iter().zip(comments) {
        let anchor = resolve_comment_anchor(
            comment,
            &item.anchor,
            reviewed_diff.as_ref(),
            live_diff.as_ref(),
            reviewed_head_sha.as_deref(),
            live_head_sha.as_deref(),
        );
        let rec = receipts.get(&comment.id);
        let matched = match_existing_thread(comment, &anchor, existing, rec);
        let (status, matched_thread_id, external_id) = if comment.state == CommentState::Declined {
            (PreviewCommentStatus::Declined, None, None)
        } else if comment.posted {
            (
                PreviewCommentStatus::AlreadyPosted,
                rec.and_then(|r| r.thread_id.clone())
                    .or_else(|| matched.and_then(|m| m.thread_id.clone())),
                rec.and_then(|r| r.external_id.clone())
                    .or_else(|| matched.map(|m| m.id.clone())),
            )
        } else if let Some(m) = matched {
            (
                PreviewCommentStatus::MatchedExistingThread,
                m.thread_id.clone().or_else(|| Some(m.id.clone())),
                Some(m.id.clone()),
            )
        } else if anchor.outdated {
            (PreviewCommentStatus::OutdatedNeedsReanchor, None, None)
        } else {
            (PreviewCommentStatus::Ready, None, None)
        };
        items.push(PreviewCommentItem {
            comment_id: comment.id.clone(),
            path: anchor.path.clone(),
            line: anchor.line,
            body: comment.body.clone(),
            anchor,
            status,
            matched_thread_id,
            external_id,
        });
    }

    Ok(BatchPostPreview {
        review_id: review.id,
        pr_number,
        reviewed_head_sha,
        live_head_sha,
        head_moved,
        items,
    })
}

/// Submit a batch of reviewed comments with revision & side anchors and full
/// partial-delivery reconciliation.
///
/// - Reconciles live PR threads before posting so retrying after a partial
///   delivery posts ONLY the missing comments (matched existing threads are
///   claimed & recorded with zero duplicate forge POSTs).
/// - Records each delivery receipt immediately on acknowledgement.
/// - On interruption (via `interrupt`), stops cleanly and preserves all
///   remaining unacknowledged comments as `Draft` (`posted: false`).
/// - Marks outdated lines explicitly (`OutdatedNeedsReanchor`) and preserves
///   them as `Draft` for re-anchoring.
/// - Never degrades a rejected inline anchor to a general PR comment without
///   explicit confirmation (`allow_general_fallback: true`).
pub async fn post_batch(
    ctx: &impl DeliveryCtx,
    user: &User,
    review_id: &Id,
    pr_number_override: Option<u64>,
    req: &BatchPostReq,
    record_learning: bool,
    interrupt: Option<Arc<AtomicBool>>,
) -> Result<BatchPostReport> {
    post_batch_with_control(
        ctx,
        user,
        review_id,
        pr_number_override,
        req,
        record_learning,
        BatchControl {
            interrupt,
            on_ack: None,
        },
    )
    .await
}

/// Invoked only after a new acknowledgement, before moving to the next item.
pub type AckHook = Arc<dyn Fn(usize, &PostReceipt) + Send + Sync>;

/// Live controls for an in-progress batch. Neither can be set by the wire payload.
#[derive(Default)]
pub struct BatchControl {
    pub interrupt: Option<Arc<AtomicBool>>,
    pub on_ack: Option<AckHook>,
}

pub async fn post_batch_with_control(
    ctx: &impl DeliveryCtx,
    user: &User,
    review_id: &Id,
    pr_number_override: Option<u64>,
    req: &BatchPostReq,
    record_learning: bool,
    control: BatchControl,
) -> Result<BatchPostReport> {
    let BatchControl { interrupt, on_ack } = control;
    let review = ctx.review_runs().get_review(review_id).await?;
    let comments = batch_comments(&review, req)?;
    let repo = ctx.review_git_store().get_repo(&review.repo_id).await?;
    let pr_number = pr_number_override.unwrap_or(review.pr_number);
    let (provider, remote) = ctx.resolve_review_provider(user, &repo).await?;
    let reviewed_diff = load_parsed_review_diff(ctx, review_id).await;
    let reviewed_head_sha = resolve_review_head_sha(ctx, &review).await;
    let receipts = load_delivery_receipts(ctx, review_id).await;

    let live_pr = provider.get_pr(&remote, pr_number).await.ok();
    let live_head_sha = live_pr
        .as_ref()
        .and_then(|p| p.summary.head_sha.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let live_diff = provider.get_pr_diff(&remote, pr_number).await.ok();
    let mut existing = live_pr.map_or_else(Vec::new, |p| p.comments);

    let mut report = BatchPostReport {
        review_id: review.id.clone(),
        pr_number,
        interrupted: false,
        acknowledged: 0,
        matched_existing: 0,
        already_posted: 0,
        remaining_drafts: 0,
        outdated: 0,
        needs_fallback_confirmation: 0,
        failed: 0,
        items: Vec::with_capacity(req.items.len()),
    };

    for (item, member) in req.items.iter().zip(comments) {
        // Re-read state after provider I/O and any earlier acknowledgements.
        let comment = ctx.review_runs().get_comment(&member.id).await?;
        if comment.review_id != review.id {
            return Err(Error::NotFound("comment not found in this review".into()));
        }
        let anchor = resolve_comment_anchor(
            &comment,
            &item.anchor,
            reviewed_diff.as_ref(),
            live_diff.as_ref(),
            reviewed_head_sha.as_deref(),
            live_head_sha.as_deref(),
        );

        if comment.state == CommentState::Declined {
            report.items.push(BatchCommentResult {
                comment_id: comment.id,
                state: comment.state,
                posted: comment.posted,
                outcome: BatchCommentOutcomeKind::Declined,
                external_id: None,
                thread_id: None,
                anchor,
                posted_as_general_fallback: false,
                error: None,
            });
            continue;
        }

        if comment.posted {
            let rec = receipts.get(&comment.id);
            report.already_posted += 1;
            report.items.push(BatchCommentResult {
                comment_id: comment.id,
                state: comment.state,
                posted: true,
                outcome: BatchCommentOutcomeKind::AlreadyPosted,
                external_id: rec.and_then(|r| r.external_id.clone()),
                thread_id: rec.and_then(|r| r.thread_id.clone()),
                anchor,
                posted_as_general_fallback: rec.is_some_and(|r| r.posted_as_general_fallback),
                error: None,
            });
            continue;
        }

        // Check interruption BEFORE claiming/posting this comment so unacknowledged
        // drafts are preserved intact as `Draft` (`posted: false`).
        if interrupt
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
        {
            report.interrupted = true;
            report.remaining_drafts += 1;
            report.items.push(BatchCommentResult {
                comment_id: comment.id,
                state: comment.state,
                posted: false,
                outcome: BatchCommentOutcomeKind::RemainingDraft,
                external_id: None,
                thread_id: None,
                anchor,
                posted_as_general_fallback: false,
                error: Some("batch interrupted before submission".to_string()),
            });
            continue;
        }

        // Idempotent thread reconciliation: match existing threads on the PR
        // (e.g. a thread created right before an earlier interruption) so we
        // NEVER post duplicates.
        if let Some(matched) =
            match_existing_thread(&comment, &anchor, &existing, receipts.get(&comment.id))
        {
            let ext_id = matched.id.clone();
            let thread_id = matched
                .thread_id
                .clone()
                .or_else(|| Some(matched.id.clone()));
            let is_general_fb = matched.path.is_none() && anchor.path.is_some();
            if ctx.review_runs().claim_comment_post(&comment.id).await? {
                let receipt = PostReceipt {
                    comment_id: comment.id.clone(),
                    external_id: Some(ext_id.clone()),
                    thread_id: thread_id.clone(),
                    posted_as_general_fallback: is_general_fb,
                    matched_existing: true,
                    anchor: anchor.clone(),
                };
                let _ = record_delivery_receipt(ctx, &review.id, &receipt).await;
                let updated = ctx
                    .review_runs()
                    .set_comment_state(&comment.id, CommentState::Approved, true)
                    .await?;
                report.matched_existing += 1;
                report.items.push(BatchCommentResult {
                    comment_id: updated.id,
                    state: updated.state,
                    posted: true,
                    outcome: BatchCommentOutcomeKind::MatchedExisting,
                    external_id: Some(ext_id),
                    thread_id,
                    anchor,
                    posted_as_general_fallback: is_general_fb,
                    error: None,
                });
                continue;
            }
        }

        let item_allow_fallback = req.allow_general_fallback || item.allow_general_fallback;

        // Outdated line detected before posting: preserve as Draft and flag for re-anchoring.
        if anchor.outdated && !item_allow_fallback {
            report.outdated += 1;
            report.remaining_drafts += 1;
            let why = anchor.outdated_reason.clone().unwrap_or_else(|| {
                "line is outdated in the current PR diff — re-anchor required".to_string()
            });
            report.items.push(BatchCommentResult {
                comment_id: comment.id,
                state: comment.state,
                posted: false,
                outcome: BatchCommentOutcomeKind::OutdatedNeedsReanchor,
                external_id: None,
                thread_id: None,
                anchor,
                posted_as_general_fallback: false,
                error: Some(why),
            });
            continue;
        }

        if !ctx.review_runs().claim_comment_post(&comment.id).await? {
            let current = ctx.review_runs().get_comment(&comment.id).await?;
            report.already_posted += 1;
            report.items.push(BatchCommentResult {
                comment_id: current.id,
                state: current.state,
                posted: current.posted,
                outcome: BatchCommentOutcomeKind::AlreadyPosted,
                external_id: None,
                thread_id: None,
                anchor,
                posted_as_general_fallback: false,
                error: None,
            });
            continue;
        }

        match post_via_provider(
            provider.as_ref(),
            &remote,
            pr_number,
            &comment,
            &anchor,
            item_allow_fallback,
        )
        .await
        {
            Ok(receipt) => {
                // Record receipt immediately on acknowledgement so any later
                // interruption preserves proof of delivery for this item.
                let _ = record_delivery_receipt(ctx, &review.id, &receipt).await;
                if record_learning {
                    let _ = append_to_review_file(&repo.path, review.pr_number, &comment).await;
                }
                let updated = ctx
                    .review_runs()
                    .set_comment_state(&comment.id, CommentState::Approved, true)
                    .await?;
                if record_learning {
                    ctx.queue_review_learning(&repo.workspace_id, &updated);
                }
                // Keep in-memory existing list current so duplicate draft rows
                // inside the same batch are also caught idempotently.
                existing.push(PrComment {
                    id: receipt.external_id.clone().unwrap_or_default(),
                    author: String::new(),
                    body: if receipt.posted_as_general_fallback {
                        general_comment_body(&comment)
                    } else {
                        comment.body.clone()
                    },
                    path: if receipt.posted_as_general_fallback {
                        None
                    } else {
                        anchor.path.clone()
                    },
                    line: if receipt.posted_as_general_fallback {
                        None
                    } else {
                        anchor.line
                    },
                    created_at: chrono::Utc::now(),
                    replies: Vec::new(),
                    resolved: false,
                    thread_id: receipt.thread_id.clone(),
                    side: if receipt.posted_as_general_fallback {
                        None
                    } else {
                        anchor.side
                    },
                    outdated: false,
                    can_edit: true,
                    review_state: None,
                    in_reply_to: None,
                    reactions: Vec::new(),
                    can_react: false,
                });
                report.acknowledged += 1;
                if let Some(ref hook) = on_ack {
                    hook(report.acknowledged, &receipt);
                }
                report.items.push(BatchCommentResult {
                    comment_id: updated.id,
                    state: updated.state,
                    posted: true,
                    outcome: BatchCommentOutcomeKind::Posted,
                    external_id: receipt.external_id,
                    thread_id: receipt.thread_id,
                    anchor: receipt.anchor,
                    posted_as_general_fallback: receipt.posted_as_general_fallback,
                    error: None,
                });
            }
            Err(failure) => {
                let _ = ctx.review_runs().release_comment_post(&comment.id).await;
                let unchanged = ctx.review_runs().get_comment(&comment.id).await?;
                let outcome = match failure.kind {
                    PostFailureKind::NeedsFallbackConfirmation => {
                        report.needs_fallback_confirmation += 1;
                        report.remaining_drafts += 1;
                        BatchCommentOutcomeKind::NeedsFallbackConfirmation
                    }
                    PostFailureKind::OutdatedAnchor => {
                        report.outdated += 1;
                        report.remaining_drafts += 1;
                        BatchCommentOutcomeKind::OutdatedNeedsReanchor
                    }
                    PostFailureKind::ForgeError => {
                        report.failed += 1;
                        report.remaining_drafts += 1;
                        BatchCommentOutcomeKind::Failed
                    }
                };
                report.items.push(BatchCommentResult {
                    comment_id: unchanged.id,
                    state: unchanged.state,
                    posted: false,
                    outcome,
                    external_id: None,
                    thread_id: None,
                    anchor: *failure.anchor,
                    posted_as_general_fallback: false,
                    error: Some(failure.message),
                });
            }
        }
    }

    Ok(report)
}
