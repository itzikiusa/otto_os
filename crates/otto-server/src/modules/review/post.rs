//! Review delivery host adapter. The public entry points remain available to
//! workflow nodes and the review routes at their original paths.

use super::{
    queue_review_learning, resolve_provider_remote, Id, Result, ReviewComment, ServerCtx, User,
};
use otto_core::domain::Repo;
use otto_review::delivery::{AuthorizedProvider, DeliveryCtx};
use otto_state::GitStore;

pub use otto_review::delivery::{
    is_head_moved_conflict, load_delivery_receipts, match_existing_thread, post_batch, post_one,
    post_one_with_options, post_review_comment, post_review_comment_with_options,
    preview_batch_post, record_delivery_receipt, resolve_comment_anchor, resolve_review_head_sha,
    BatchCommentItemReq, BatchCommentOutcomeKind, BatchCommentResult, BatchPostPreview,
    BatchPostReport, BatchPostReq, CommentAnchor, CommentAnchorOverride, PostFailure,
    PostFailureKind, PostOptions, PostOutcome, PostReceipt, PreviewCommentItem,
    PreviewCommentStatus, StoredDeliveryReceipt,
};

impl DeliveryCtx for ServerCtx {
    fn review_git_store(&self) -> &GitStore {
        &self.git_store
    }

    async fn resolve_review_provider(
        &self,
        user: &User,
        repo: &Repo,
    ) -> Result<AuthorizedProvider> {
        resolve_provider_remote(self, user, repo).await
    }

    fn queue_review_learning(&self, workspace_id: &Id, comment: &ReviewComment) {
        queue_review_learning(self, workspace_id, comment);
    }
}

#[cfg(test)]
#[path = "post_tests.rs"]
mod tests;
