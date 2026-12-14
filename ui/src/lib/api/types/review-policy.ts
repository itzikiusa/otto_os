// Shared limits for saved counts. The CI file format version is independent of the revision.
export interface ReviewLimits {
  version: 1;
  max_open?: number;
  max_in_progress?: number;
  max_unreviewed_growth?: number;
}

export interface ReviewPolicyVersion {
  id: number;
  limits: ReviewLimits;
  mine: boolean;
  approved: boolean;
  created_at: string;
}

export interface ReviewPolicyState {
  revision: number;
  default_id: number | null;
  pin_id: number | null;
  can_edit: boolean;
  can_promote: boolean;
  versions: ReviewPolicyVersion[];
  history: {
    action: 'propose' | 'promote' | 'restore' | 'pin' | 'unpin';
    version_id: number;
    created_at: string;
    actor_id: string | null;
    /** Included only for the proposing person and administrators. */
    rationale?: string;
    /** Only an administrator reading as a person sees review notes. */
    review_note?: string;
  }[];
}

export type ReviewPolicyChange = { revision: number } & (
  | { action: 'propose'; limits: ReviewLimits; rationale?: string }
  | { action: 'promote' | 'restore'; version_id: number; review_note?: string }
  | { action: 'pin'; version_id: number }
  | { action: 'unpin' }
);
