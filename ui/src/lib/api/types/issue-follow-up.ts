import type { CreateIssueResp } from './git';

export interface JiraCreateRequirements {
  description_allowed: boolean;
  description_required: boolean;
  additional_required: string[];
}

// Optional Jira follow-up receipt. Only the issue key and destination survive a reload.
export type IssueFollowUp =
  | { status: 'clear' }
  | { status: 'pending'; project_key: string; attempt_id: string; can_retry: boolean }
  | { status: 'linked'; issue: CreateIssueResp };

export interface RecoverIssueFollowUp {
  follow_up_id: string;
  attempt_id: string;
  key: string;
}
