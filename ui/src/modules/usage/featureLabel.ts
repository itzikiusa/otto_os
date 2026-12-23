import { kindLabel } from '../../lib/labels';

// The by-kind buckets the server emits that read better than the shared kind
// label; every other kind (goal_loop, scheduled_task …) takes lib/labels'.
const FEATURE_LABELS: Record<string, string> = {
  review: 'Code review',
  product: 'Product AI',
  channel: 'Channels',
  agent: 'Agents',
  workflow: 'Workflows',
  ide: 'IDE',
  personal_agent: 'Personal agents',
  commit: 'Commit messages',
  commit_message: 'Commit messages',
  commit_draft: 'Commit drafts',
  connection: 'Connections',
  thread: 'Threads',
  git_commit: 'Commit messages',
  git_pr: 'Pull requests',
  external: 'Unattributed',
  deleted: 'Unmatched sessions',
  unmatched: 'Unmatched sessions',
};

export function featureLabel(k: string): string {
  return FEATURE_LABELS[k] ?? (k ? kindLabel(k) : 'Other');
}
