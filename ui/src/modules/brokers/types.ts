// Module-local types for the B6 broker operator workflow features.
// Shared wire contracts are re-exported from lib/api/types.ts.

import type {
  ConsumeReq,
  ConsumeResp,
  GroupSummary,
  SchemaSubject,
} from '../../lib/api/types';
import type { ClusterView } from '../../lib/stores/brokers.svelte';

export interface SchemaSubjectsPage {
  items: SchemaSubject[];
  total: number;
  offset: number;
  limit: number;
}

export interface BrokersConsumeReq extends ConsumeReq {
  exact_offsets?: { partition: number; offset: number }[] | null;
}

export interface BrokersConsumeResp extends ConsumeResp {
  next_offsets?: { partition: number; offset: number }[];
}

export interface GroupCatalogResp {
  generation: number;
  seq: number;
  lag_pending: boolean;
  groups: GroupSummary[];
}

export interface GroupLagDelta {
  group_id: string;
  total_lag: number | null;
  lag_pending: boolean;
}

export interface GroupLagDeltasResp {
  generation: number;
  seq: number;
  lag_pending: boolean;
  resync?: boolean;
  deltas: GroupLagDelta[];
}

// ---- Schema registry version history & compat --------------------------------

export type {
  BrokerSchemaVersion as SchemaVersion,
  BrokerSchemaVersionDetail as SchemaVersionDetail,
} from '../../lib/api/types';

export interface CompatCheckResp {
  compatible: boolean;
  messages: string[];
}

// ---- DLQ / Replay ------------------------------------------------------------

export type ReplaySelector =
  | { type: 'latest'; count: number }
  | { type: 'offset_range'; partition: number; from: number; to: number }
  | { type: 'timestamp'; timestamp_ms: number; limit: number };

export interface ReplayEvidence {
  partition: number;
  offset: number;
  key_preview: string | null;
  target_partition: number;
  target_offset: number;
}

export type { BrokerReplayResp as ReplayResp } from '../../lib/api/types';
export type { ReplayPrefill } from './messagePrefill';

/** Cross-tab jump from Consumer Groups into TopicDetail at a specific partition & offset. */
export interface TopicJumpTarget {
  topic: string;
  partition: number;
  offset: number;
  seq: number;
}

// ---- Offset-reset dry-run preview -------------------------------------------

export interface DryRunPartition {
  topic: string;
  partition: number;
  current_offset: number;
  target_offset: number;
  /** Positive = lag decreases; negative = lag increases (rewinding). */
  lag_delta: number;
}

export interface DryRunResp {
  group: string;
  partitions: DryRunPartition[];
  total_lag_before: number;
  total_lag_after: number;
  /** Set when the real reset would be refused (e.g. the group still has live
   *  consumers: "consumer group g is Stable; stop its consumers first") —
   *  the same text as the 409. Absent when the reset can go ahead. */
  warning?: string;
}

// ---- Lag alerts --------------------------------------------------------------

export interface LagAlert {
  id: string;
  cluster_id: string;
  topic: string;
  group_name: string;
  threshold: number;
  enabled: boolean;
  created_at: string;
  /** The current lag when it is at or over the threshold (evaluated when the
   *  list is fetched); absent when not breached or not evaluated. */
  breach_lag?: number;
  /** The group's summed lag on the topic, evaluated for this response; absent
   *  when the alert is disabled or the group couldn't be described in time. */
  current_lag?: number;
}

/** The per-cluster views, in tab order (BrokersPage + the embedded ClusterViewer).
 *  `ClusterView` is defined beside the brokers store (lib/), which the agent
 *  UI commands share. */
export type { ClusterView };
export const CLUSTER_VIEWS: { id: ClusterView; label: string }[] = [
  { id: 'overview', label: 'Overview' },
  { id: 'topics', label: 'Topics' },
  { id: 'groups', label: 'Consumer groups' },
  { id: 'schema', label: 'Schema Registry' },
  { id: 'replay', label: 'Replay' },
  { id: 'alerts', label: 'Lag alerts' },
];
