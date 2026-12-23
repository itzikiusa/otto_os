// Contract mirror: MCP auto-approve rules. Re-exported by ./mcp.ts.
// Mirrors docs/contracts/api.md — change them together.

import type { Id } from './core';
import type { McpSlackAsMeRef } from './mcpSlack';

// --- MCP auto-approve rules (`/mcp/auto-approve`) ---------------------------
// The explicit, opt-in policy under which a mutating `otto.*` tool call skips
// the per-call human approval. Mirrors `otto_state::McpAutoApproveRule`.

export type McpAutoApproveScope = 'global' | 'workspace' | 'session';
export type McpAutoApproveTargetKind = 'tool' | 'category';

/** The short rule reference on a catalog tool / a governed envelope
 *  (`auto_approved_by`). */
export interface McpAutoApproveRef {
  id: Id;
  name: string;
  scope: McpAutoApproveScope;
  workspace_id?: Id | null;
  session_id?: Id | null;
  target_kind: McpAutoApproveTargetKind;
  /** Bare tool name (`create_pr`) or category label (`Git`). */
  target: string;
  /** Only calls matching a particular argument filter are covered. */
  narrowed?: boolean;
  /** Catalog only: the rule lets agents act AS A PERSON in Slack. Only that
   *  person's own calls are covered (`mine` = the signed-in user). */
  slack_as_me?: McpSlackAsMeRef;
}

export interface McpAutoApproveRule extends McpAutoApproveRef {
  enabled: boolean;
  /** The second explicit toggle — only ever true on a per-tool rule for an
   *  irreversible tool. */
  allow_irreversible: boolean;
  note?: string | null;
  created_by: Id;
  created_at: string;
  updated_at: string;
  /** Display labels (GET/POST/PATCH responses). */
  workspace_name?: string;
  session_title?: string;
  /** True when the rule's tool is in the irreversible tier. */
  irreversible?: boolean;
  /** Narrowing: the rule covers only calls whose resolved arguments carry
   *  these values (per-tool rules; set on create). */
  args_match?: Record<string, string> | null;
  /** The rule can reach a production-tagged connection (`argocd_action`). */
  includes_production?: boolean;
}

/** `GET /mcp/auto-approve`. */
export interface McpAutoApproveList {
  rules: McpAutoApproveRule[];
  /** The categories a category rule may name (each has ≥1 mutating tool),
   *  with their mutating tools and which are irreversible. */
  categories: { category: string; tools: {
    name: string;
    irreversible: boolean;
    workspace_eligible?: boolean;
    person_only?: boolean;
  }[] }[];
}

/** `POST /mcp/auto-approve`. */
export interface CreateMcpAutoApproveReq {
  /** Defaults to "<target> — <scope>". */
  name?: string;
  enabled?: boolean;
  scope: McpAutoApproveScope;
  /** Required iff scope = workspace. */
  workspace_id?: Id;
  /** Required iff scope = session. */
  session_id?: Id;
  target_kind: McpAutoApproveTargetKind;
  /** Bare or `otto.`-prefixed tool name, or a category label. */
  target: string;
  /** Required (true) for an irreversible tool; refused on a category rule. */
  allow_irreversible?: boolean;
  note?: string;
  /** Per-tool narrowing, e.g. `{ connection_id, app, action }`. */
  args_match?: Record<string, string>;
  /** Slack post / reaction only, scope `global`: let agents act as the
   *  signed-in person in every channel and direct message. Otto fills in the
   *  account; `team` is needed when several are connected. */
  slack_as_me?: { team?: string };
}

/** `PATCH /mcp/auto-approve/{id}`. */
export interface UpdateMcpAutoApproveReq {
  name?: string;
  enabled?: boolean;
  allow_irreversible?: boolean;
  note?: string;
}
