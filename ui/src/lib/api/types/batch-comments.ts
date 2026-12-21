// Pull request comment batches
import type { Id } from './core';
import type { CommentAnchor, CommentAnchorOverride, ReviewCommentState } from './review';
export interface BatchCommentItemReq extends CommentAnchorOverride {
  comment_id: Id;
  allow_general_fallback?: boolean;
}

export interface BatchPostReq {
  items: BatchCommentItemReq[];
  allow_general_fallback?: boolean;
}

type PreviewCommentStatus =
  | 'ready'
  | 'already_posted'
  | 'matched_existing_thread'
  | 'outdated_needs_reanchor'
  | 'declined';

interface PreviewCommentItem {
  comment_id: Id;
  path: string | null;
  line: number | null;
  body: string;
  anchor: CommentAnchor;
  status: PreviewCommentStatus;
  matched_thread_id?: string;
  external_id?: string;
}

export interface BatchPostPreview {
  review_id: Id;
  pr_number: number;
  reviewed_head_sha?: string;
  live_head_sha?: string;
  head_moved: boolean;
  items: PreviewCommentItem[];
}

type BatchCommentOutcomeKind =
  | 'posted'
  | 'matched_existing'
  | 'already_posted'
  | 'outdated_needs_reanchor'
  | 'needs_fallback_confirmation'
  | 'declined'
  | 'remaining_draft'
  | 'failed';

interface BatchCommentResult {
  comment_id: Id;
  state: ReviewCommentState;
  posted: boolean;
  outcome: BatchCommentOutcomeKind;
  external_id?: string;
  thread_id?: string;
  anchor: CommentAnchor;
  posted_as_general_fallback: boolean;
  error?: string;
}

export interface BatchPostReport {
  review_id: Id;
  pr_number: number;
  interrupted: boolean;
  acknowledged: number;
  matched_existing: number;
  already_posted: number;
  remaining_drafts: number;
  outdated: number;
  needs_fallback_confirmation: number;
  failed: number;
  items: BatchCommentResult[];
}
