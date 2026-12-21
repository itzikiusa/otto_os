// TS mirror of crates/otto-core (domain.rs + api.rs) and crates/otto-ide
// (types*). Keep in lockstep — the Rust side is the source of truth
// (docs/contracts/api.md).
//
// Barrel: the contract mirror is split by area under ./types/. Import from
// `lib/api/types` as before; every name resolves through these re-exports.

export * from './types/activity';
export * from './types/argocd';
export * from './types/gha';
export * from './types/agent-runtime'; // Includes RuntimeThreadPage, TurnInput and RuntimeDraftContent.plan.
export * from './types/api-client';
export * from './types/auth'; // Includes separate built-in and plugin grants.
export * from './types/automation';
export * from './types/aws';
export * from './types/brokers';
export * from './types/browser';
export * from './types/connections';
export * from './types/containers';
export * from './types/core';
export * from './types/database';
export * from './types/design';
export * from './types/design-assist';
export * from './types/events';
export * from './types/fs'; // FsBrowse reports incomplete host and session directory listings.
export * from './types/git';
export * from './types/issue-follow-up';
export * from './types/git-merge';
export * from './types/git-commit';
export * from './types/goal-loops';
export * from './types/ide';
export * from './types/scratch-mockups';
export * from './types/ide-notebooks';
export * from './types/ide-db-watch';
export * from './types/ide-intelligence';
export * from './types/review-policy'; // Includes optional, visibility-scoped event notes.
export * from './types/ide-security'; // Includes SarifReportedSource on exported run properties.
export * from './types/ide-unity';
export * from './types/ide-go-opt';
export * from './types/insights-share';
export * from './types/integrations';
export * from './types/issue-update';
export * from './types/jenkins';
export * from './types/jenkins-env';
export * from './types/jenkinsLog';
export * from './types/k8s';
export * from './types/k8s-monitor';
export * from './types/machine';
export * from './types/mcp';
export * from './types/media';
export * from './types/memory';
export * from './types/notifications';
export * from './types/orchestrator';
export * from './types/personal-agents';
export type { ProductStopTurnReq, ProductStopTurnResp, ProductTurnIdentity } from './types/product';
export * from './types/review';
export * from './types/security-review';
export * from './types/sessions';
export * from './types/simulators';
export * from './types/skills-context';
export * from './types/skills-eval';
export * from './types/storage';
export * from './types/telemetry';
export * from './types/thread-flows';
export * from './types/transcript';
export * from './types/ui-control';
export * from './types/usage-limits';
export type { SessionUsage, UsageReport, UsageSummary, UnattendedBudget, UnattendedUpdate, UnattendedWindow, UnattendedStatus } from './types/usage';
export * from './types/worktree-ready';
export * from './types/vault';
export * from './types/workflows';

/** Optional params on steps that launch a new workflow agent thread. */
export interface WorkflowThreadOptions {
  access_mode?: import('./types/agent-runtime').RuntimeAccessMode;
}
export * from './types/optimize';
export * from './types/ws-term';

export type * from './room-types';
export type * from './room-recap-types';
export type * from './db-multirun-types';
export type * from './maintenance-types';
// Product publication and paged transcript contracts (full set: modules/product/types).
export type {
  ReviewedContent, PublishAsRfcReq, PublishAsStoryReq, ProductTranscriptSummary,
  ProductTranscriptPage, ProductTranscriptSearchPage,
} from './types/product';
export type { ProductPublicationPreview } from './types/product-studio';
export type {
  TailnetDevice, PhoneServing, PhoneAccessStatus, PairingCreated, PairingStatus, PairingView,
  PhoneDevice, PairClaimResult, PairPollResult,
} from './types/phone';

/** POST /plugin-admin/preview. The fingerprint covers manifest and prior registration. */
export interface PluginInstallPreview {
  manifest: {
    slug: string; name: string; version: string; description: string; icon: string;
    exec: string[]; ui: string | null; health: string | null;
    capabilities: string[] | null; agent_tools: boolean;
  };
  installed_version: string | null;
  installed_at: string | null;
  enabled: boolean;
  preview_id: string;
}

export interface PluginInstallRequest {
  source: string;
  expected_preview?: string;
}
export type * from './types/context-operations';
export type * from './types/execution-operations';
export type * from './types/mcp-operations';
export type * from './types/phone-operations';
export type * from './types/plugin-operations';
export type * from './types/review-operations';
export type * from './types/skill-operations';
export type * from './types/vault-operations';
export type * from './types/secret-leases';
export type * from './types/context-actions';
export type * from './types/creative-actions';
export type * from './types/device-actions';
export type * from './types/git-actions';
export type * from './types/runtime-actions';
