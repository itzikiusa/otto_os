// Argo CD — mirrors crates/otto-argocd (docs/contracts/api.md "Argo CD").

import type { Environment } from './connections';

/** `GET /argocd/connections` row. The API token never leaves the daemon. */
export interface ArgoCdConnection {
  id: string;
  workspace_id?: string;
  name: string;
  url: string;
  /** A token is stored in the Keychain. */
  has_token: boolean;
  environment: Environment;
  color?: string;
  /** Loopback / LAN address allowed (metadata and Otto's port never). */
  allow_private: boolean;
  created_by?: string;
  created_at: string;
  updated_at: string;
}

/** `POST /argocd/connections`. `token`: a local account's API key. */
export interface CreateArgoCdConnectionReq {
  name: string;
  url: string;
  token: string;
  workspace_id?: string;
  environment?: Environment;
  color?: string;
  allow_private?: boolean;
}

/** `PATCH /argocd/connections/{id}`: `token` absent/empty keeps the stored
 *  one; `""` clears `color`; another origin needs `token` again. */
export type PatchArgoCdConnectionReq = Partial<CreateArgoCdConnectionReq>;

export type ArgoCdProof = 'yes' | 'no' | 'unknown';

export type ArgoCdProblem =
  | 'refused'
  | 'unreachable'
  | 'auth'
  | 'permission'
  | 'not_found'
  | 'redirected'
  | 'too_large'
  | 'upstream';

/** `POST /argocd/connections/{id}/test` — always 200. */
export interface ArgoCdTestResp {
  ok: boolean;
  latency_ms: number;
  message: string;
  problem?: ArgoCdProblem;
  version?: string;
  username?: string;
  can_sync: ArgoCdProof;
}

export interface ArgoCdOperation {
  /** Running, Succeeded, Failed, Error, Terminating. */
  phase: string;
  message?: string;
  started_at?: string;
  finished_at?: string;
}

/** `GET …/apps` row: only what a list shows. */
export interface ArgoCdApp {
  name: string;
  /** Set for an app outside Argo CD's own namespace: pass it back as `?app_namespace=`. */
  app_namespace?: string;
  previous_names?: string[];
  project: string;
  /** Synced, OutOfSync, Unknown. */
  sync: string;
  /** Healthy, Progressing, Degraded, Suspended, Missing, Unknown. */
  health: string;
  health_message?: string;
  revision?: string;
  repo?: string;
  path?: string;
  chart?: string;
  target_revision?: string;
  images: string[];
  destination: { server?: string; name?: string; namespace?: string };
  auto_sync: boolean;
  operation?: ArgoCdOperation;
  reconciled_at?: string;
}

export interface ArgoCdInitiator {
  username?: string;
  automated: boolean;
}

export interface ArgoCdSourceRef {
  repo?: string;
  path?: string;
  chart?: string;
  target_revision?: string;
}

export interface ArgoCdHistoryEntry {
  /** What `rollback` takes. */
  id: number;
  revision: string;
  deployed_at?: string;
  deploy_started_at?: string;
  initiated_by?: ArgoCdInitiator;
  source?: ArgoCdSourceRef;
}

export interface ArgoCdResourceStatus {
  group?: string;
  version: string;
  kind: string;
  namespace?: string;
  name: string;
  status?: string;
  health?: string;
  health_message?: string;
  hook: boolean;
  requires_pruning: boolean;
  wave?: number;
}

export interface ArgoCdSyncResult {
  group?: string;
  kind: string;
  namespace?: string;
  name: string;
  status?: string;
  message?: string;
  hook_phase?: string;
  sync_phase?: string;
}

/** `GET …/apps/{app}`. */
export interface ArgoCdAppDetail extends ArgoCdApp {
  /** Newest first. */
  history: ArgoCdHistoryEntry[];
  conditions: { type: string; message: string; last_transition?: string }[];
  resources: ArgoCdResourceStatus[];
  last_operation?: ArgoCdOperation & {
    revision?: string;
    dry_run: boolean;
    prune: boolean;
    initiated_by?: ArgoCdInitiator;
    results: ArgoCdSyncResult[];
  };
  selective_sync?: boolean;
  windows?: { can_sync: boolean | null; assigned: {kind:string; schedule:string; duration:string; timezone:string|null}[] };
  external_urls: string[];
  sync_policy: { automated: boolean; prune: boolean; self_heal: boolean };
}

export interface ArgoCdNode {
  uid: string;
  group?: string;
  version: string;
  kind: string;
  namespace?: string;
  name: string;
  /** Parent uids. */
  parents: string[];
  health?: { status: string; message?: string };
  images: string[];
  info: { name: string; value: string }[];
  created_at?: string;
}

/** `GET …/apps/{app}/tree`. */
export interface ArgoCdTree {
  nodes: ArgoCdNode[];
  observations?: {
    uid: string;
    available: boolean;
    containers: { name: string; image: string; digest: string | null; ready: boolean }[];
    metrics: { name: string; phase: string; value: number | null; measured_at: string | null }[];
  }[];
}

/** `GET …/apps/{app}/events` row (newest first). */
export interface ArgoCdEvent {
  /** Normal, Warning. */
  type: string;
  reason: string;
  message: string;
  count: number;
  first_seen?: string;
  last_seen?: string;
  object: { kind: string; name: string; namespace?: string };
  source?: string;
}

/** `GET …/apps/{app}/diff` row: live vs desired, JSON text each. */
export interface ArgoCdDiffItem {
  group?: string;
  kind: string;
  namespace?: string;
  name: string;
  modified: boolean;
  hook: boolean;
  live?: string;
  desired?: string;
}

/** `GET …/apps/{app}/manifests`. */
export interface ArgoCdManifests {
  revision?: string;
  source_type?: string;
  /** JSON text each. */
  manifests: string[];
}

/** `GET …/apps/{app}/logs`. */
export interface ArgoCdLogs {
  lines: { pod?: string; time?: string; text: string }[];
  truncated: boolean;
}

/** `GET …/apps/{app}/rollouts` row. */
export interface ArgoCdRollout {
  namespace: string;
  name: string;
  health?: string;
  health_message?: string;
  strategy: 'canary' | 'blue_green' | 'other';
  phase?: string;
  message?: string;
  paused: boolean;
  aborted: boolean;
  step?: number;
  steps?: number;
  weight?: number;
  next_weight?: number;
  analysis?: string;
  stable_rs?: string;
  current_rs?: string;
  replicas?: number;
  ready?: number;
  updated?: number;
  available?: number;
  /** Argo CD's resource actions for it (`resume`, `promote-full`, …). */
  actions: { name: string; disabled: boolean }[];
}

/** Every action answers this. */
export interface ArgoCdActionResult {
  message: string;
  app?: ArgoCdApp;
}

/** `POST …/apps/{app}/sync` (`?app_namespace=` on every per-app route). */
export interface ArgoCdSyncReq {
  resources?: { group?: string; kind: string; name: string; namespace?: string }[];
  confirm_name: string;
  revision?: string;
  prune?: boolean;
  dry_run?: boolean;
}

export interface ArgoCdRefreshReq {
  hard?: boolean;
}

export interface ArgoCdRollbackReq {
  confirm_name: string;
  id: number;
  prune?: boolean;
  dry_run?: boolean;
}

export interface ArgoCdStopReq {
  confirm_name: string;
}

/** `POST …/apps/{app}/resource-action`; `action` is Argo CD's name. */
export interface ArgoCdResourceActionReq {
  confirm_name: string;
  action: string;
  kind: string;
  name: string;
  namespace?: string;
  group?: string;
  version?: string;
}
