import type { Feature, Capability, WorkspaceRole } from '../../lib/api/types';

export const FEATURE_LABELS: Record<Feature, string> = {
  agents: 'Agents', connections: 'Connections', database: 'Database',
  git: 'Git', issues: 'Issues', product: 'Product',
  api_client: 'API Client', workflows: 'Workflows', channels: 'Channels',
  skill_eval: 'Skills Evaluator', skills: 'Skills', insights: 'Insights',
  usage: 'Usage', self_improvement: 'Self-Improvement', context: 'Context',
  settings: 'Settings', users: 'Users', canvas: 'Canvas', design: 'Design Hall',
  mcp: 'MCP Control Plane', scheduled_tasks: 'Scheduled Tasks',
  browser: 'Browser',
  aws: 'AWS — accounts', aws_s3: 'AWS — S3', aws_sqs: 'AWS — SQS', aws_ec2: 'AWS — EC2',
  aws_athena: 'AWS — Athena', aws_eks: 'AWS — EKS', aws_rds: 'AWS — RDS', kubernetes: 'Kubernetes', containers: 'Containers', ci: 'CI/CD',
};
// Derived, never hand-listed: the grants PUT is a full replace, so a
// `Feature` missing from a hand-kept list was wiped on the next save. The
// `Record<Feature, …>` type makes a new feature a compile error here instead.
export const ALL_FEATURES = Object.keys(FEATURE_LABELS) as Feature[];
export const CAP_OPTIONS: Capability[] = ['none', 'view', 'edit', 'admin'];

/** Workspace roles in the order the matrix offers them, and their names. */
export const roleOptions: (WorkspaceRole | 'none')[] = ['none', 'viewer', 'editor', 'admin'];
export const ROLE_LABEL: Record<WorkspaceRole | 'none', string> = { none: 'None', viewer: 'Viewer', editor: 'Editor', admin: 'Admin' };
export const CAP_LABEL: Record<Capability, string> = { none: 'None', view: 'View', edit: 'Edit', admin: 'Admin' };
