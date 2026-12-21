// MCP catalog operations, workspace visibility explanation, direct-vs-governed
// migration comparison, schema provenance, saved argument validation, alias
// conflict detection, and safe turn-boundary catalog refresh queueing.
// Covers: OT-24.04, OT-24.05, OT-24.06, OT-24.07, OT-24.13, OT-24.28.

import type { BadgeTone } from '../../lib/status';
import type {
  McpVisibilityFactor as VisibilityFactor,
  McpWorkspaceVisibilityExplanation as WorkspaceVisibilityExplanation,
  McpCatalogToolEntry as CatalogToolEntry,
  McpMigrationToolComparison as MigrationToolComparison,
  McpCatalogMigrationComparison as CatalogMigrationComparison,
  McpToolSchemaProvenance as ToolSchemaProvenance,
  McpSavedArgIssue as SavedArgIssue,
  McpSavedArgsValidationReport as SavedArgsValidationReport,
} from '../../lib/api/types/mcp-operations';

export type {
  VisibilityFactor,
  WorkspaceVisibilityExplanation,
  CatalogToolEntry,
  MigrationToolComparison,
  CatalogMigrationComparison,
  ToolSchemaProvenance,
  SavedArgIssue,
  SavedArgsValidationReport,
};
export type {
  McpMigrationToolStatus as MigrationToolStatus,
  McpServerHandshakeProvenance as ServerHandshakeProvenance,
  McpServerSchemaProvenanceState as ServerSchemaProvenanceState,
} from '../../lib/api/types/mcp-operations';

// ---- OT-24.04: Workspace visibility explanation ---------------------------

export interface WorkspaceVisibilityServerInput {
  id: string;
  name: string;
  workspace_id: string;
  enabled: boolean;
  default_tool_access: string;
  all_workspaces?: boolean;
  shared_workspace_ids?: string[];
}

export interface WorkspaceVisibilityToolInput {
  name: string;
  enabled: boolean;
  unreviewed?: boolean;
  risk_label?: string;
}

export interface WorkspaceAllowlistInput {
  workspace_id: string;
  server_id: string;
  tool_name?: string | null;
  mode: 'allow' | 'deny' | string;
}

export interface WorkspacePolicyInput {
  id: string;
  name: string;
  workspace_id?: string | null;
  enabled: boolean;
  effect: string;
  tool?: string;
  reason?: string | null;
}

export function explainWorkspaceVisibility(
  server: WorkspaceVisibilityServerInput,
  tool: WorkspaceVisibilityToolInput | null,
  toolName: string,
  targetWorkspaceId: string,
  allowlist: WorkspaceAllowlistInput[] = [],
  policies: WorkspacePolicyInput[] = [],
): WorkspaceVisibilityExplanation {
  const factors: VisibilityFactor[] = [];
  let blockingStage: string | null = null;

  const inHome = server.workspace_id === targetWorkspaceId;
  const reachable =
    inHome ||
    Boolean(server.all_workspaces) ||
    Boolean(server.shared_workspace_ids?.includes(targetWorkspaceId));

  if (reachable) {
    factors.push({
      stage: 'workspace_scope',
      passed: true,
      summary: inHome
        ? `Server '${server.name}' lives in workspace '${targetWorkspaceId}'.`
        : server.all_workspaces
          ? `Server '${server.name}' is shared with all workspaces (home '${server.workspace_id}').`
          : `Server '${server.name}' is shared from '${server.workspace_id}' into '${targetWorkspaceId}'.`,
    });
  } else {
    factors.push({
      stage: 'workspace_scope',
      passed: false,
      summary: `Server '${server.name}' belongs to workspace '${server.workspace_id}' and is not shared with '${targetWorkspaceId}'.`,
    });
    blockingStage = 'workspace_scope';
  }

  if (server.enabled) {
    factors.push({ stage: 'server_enabled', passed: true, summary: `Server '${server.name}' is enabled.` });
  } else {
    factors.push({ stage: 'server_enabled', passed: false, summary: `Server '${server.name}' is disabled.` });
    blockingStage ??= 'server_enabled';
  }

  if (!tool) {
    factors.push({
      stage: 'tool_discovered',
      passed: false,
      summary: `Tool '${toolName}' has not been discovered on '${server.name}'.`,
    });
    blockingStage ??= 'tool_discovered';
  } else if (!tool.enabled) {
    factors.push({
      stage: 'tool_enabled',
      passed: false,
      summary: tool.unreviewed
        ? `Tool '${toolName}' is newly discovered and disabled until reviewed.`
        : `Tool '${toolName}' is disabled in per-tool settings.`,
    });
    blockingStage ??= 'tool_enabled';
  } else {
    factors.push({ stage: 'tool_enabled', passed: true, summary: `Tool '${toolName}' is enabled.` });
  }

  const matching = allowlist.filter(
    (e) =>
      e.workspace_id === targetWorkspaceId &&
      e.server_id === server.id &&
      (!e.tool_name || e.tool_name === toolName),
  );
  if (matching.some((e) => e.mode === 'deny')) {
    factors.push({
      stage: 'workspace_allowlist',
      passed: false,
      summary: `Workspace '${targetWorkspaceId}' allowlist explicitly denies '${toolName}'.`,
    });
    blockingStage ??= 'workspace_allowlist';
  } else if (matching.some((e) => e.mode === 'allow')) {
    factors.push({
      stage: 'workspace_allowlist',
      passed: true,
      summary: `Workspace '${targetWorkspaceId}' allowlist explicitly allows '${toolName}'.`,
    });
  } else if (server.default_tool_access === 'deny') {
    factors.push({
      stage: 'workspace_allowlist',
      passed: false,
      summary: `Server '${server.name}' defaults to deny and '${toolName}' is not allowlisted in '${targetWorkspaceId}'.`,
    });
    blockingStage ??= 'workspace_allowlist';
  } else {
    factors.push({
      stage: 'workspace_allowlist',
      passed: true,
      summary: `Allowed by server '${server.name}' default access in '${targetWorkspaceId}'.`,
    });
  }

  const denyPolicy = policies.find(
    (p) =>
      p.enabled &&
      p.effect === 'deny' &&
      (!p.workspace_id || p.workspace_id === targetWorkspaceId) &&
      (!p.tool || p.tool === toolName),
  );
  if (denyPolicy) {
    factors.push({
      stage: 'policy',
      passed: false,
      summary: `Denied by policy '${denyPolicy.name}': ${denyPolicy.reason ?? 'policy rule matched'}.`,
    });
    blockingStage ??= 'policy';
  } else {
    factors.push({
      stage: 'policy',
      passed: true,
      summary: `No policy denies '${toolName}' in '${targetWorkspaceId}'.`,
    });
  }

  const visible = blockingStage === null;
  const firstFail = factors.find((f) => !f.passed)?.summary ?? 'blocked';
  return {
    server_id: server.id,
    server_name: server.name,
    tool_name: toolName,
    home_workspace_id: server.workspace_id,
    target_workspace_id: targetWorkspaceId,
    visible,
    can_invoke: visible,
    executed: false,
    decision: visible ? 'visible' : 'refused',
    summary: visible
      ? `Tool '${toolName}' on '${server.name}' is visible and invokable in workspace '${targetWorkspaceId}'.`
      : `Tool '${toolName}' is unavailable in workspace '${targetWorkspaceId}': ${firstFail}`,
    blocking_stage: blockingStage,
    factors,
  };
}

// ---- OT-24.05: Compare direct vs governed catalogs during migration -------

function canonicalJson(v: unknown): string {
  if (v === null || typeof v !== 'object') return JSON.stringify(v ?? {});
  if (Array.isArray(v)) return `[${v.map(canonicalJson).join(',')}]`;
  const rec = v as Record<string, unknown>;
  const keys = Object.keys(rec).sort();
  return `{${keys.map((k) => `${JSON.stringify(k)}:${canonicalJson(rec[k])}`).join(',')}}`;
}

export function compareDirectAndGovernedCatalogs(
  serverName: string,
  directTools: CatalogToolEntry[],
  governedTools: CatalogToolEntry[],
): CatalogMigrationComparison {
  const directMap = new Map(directTools.map((t) => [t.name, t]));
  const governedMap = new Map(governedTools.map((t) => [t.name, t]));
  const allNames = [...new Set([...directMap.keys(), ...governedMap.keys()])].sort();

  const entries: MigrationToolComparison[] = [];
  let matched = 0;
  let restricted = 0;
  let diverged = 0;
  let missing = 0;
  let added = 0;

  for (const name of allNames) {
    const d = directMap.get(name);
    const g = governedMap.get(name);
    if (d && g) {
      const schemaMatches = canonicalJson(d.input_schema ?? {}) === canonicalJson(g.input_schema ?? {});
      const invokable = g.enabled !== false && !g.denied_by_policy;
      if (!schemaMatches) {
        diverged++;
        entries.push({
          tool_name: name,
          status: 'schema_diverged',
          direct_present: true,
          governed_present: true,
          governed_invokable: invokable,
          schema_matches: false,
          summary: `Tool '${name}' schema differs between direct and governed catalogs.`,
        });
      } else if (!invokable) {
        restricted++;
        entries.push({
          tool_name: name,
          status: 'governance_restricted',
          direct_present: true,
          governed_present: true,
          governed_invokable: false,
          schema_matches: true,
          summary: g.denied_by_policy
            ? `Tool '${name}' is denied by policy in governed mode (calls refused without execution).`
            : `Tool '${name}' is disabled in governed mode (calls refused without execution).`,
        });
      } else if (g.require_approval) {
        restricted++;
        entries.push({
          tool_name: name,
          status: 'governance_restricted',
          direct_present: true,
          governed_present: true,
          governed_invokable: true,
          schema_matches: true,
          summary: `Tool '${name}' matches schema and requires approval in governed mode.`,
        });
      } else {
        matched++;
        entries.push({
          tool_name: name,
          status: 'matched',
          direct_present: true,
          governed_present: true,
          governed_invokable: true,
          schema_matches: true,
          summary: `Tool '${name}' has identical schema and is allowed in governed mode.`,
        });
      }
    } else if (d) {
      missing++;
      entries.push({
        tool_name: name,
        status: 'only_in_direct',
        direct_present: true,
        governed_present: false,
        governed_invokable: false,
        schema_matches: false,
        summary: `Tool '${name}' exists in direct catalog only; run Discover before migration.`,
      });
    } else if (g) {
      added++;
      entries.push({
        tool_name: name,
        status: 'only_in_governed',
        direct_present: false,
        governed_present: true,
        governed_invokable: g.enabled !== false && !g.denied_by_policy,
        schema_matches: false,
        summary: `Tool '${name}' exists in governed catalog only.`,
      });
    }
  }

  const readiness =
    missing > 0 || diverged > 0 ? 'blocked' : restricted > 0 || added > 0 ? 'needs_review' : 'ready';

  return {
    server_name: serverName,
    readiness,
    direct_count: directTools.length,
    governed_count: governedTools.length,
    matched_count: matched,
    restricted_count: restricted,
    diverged_count: diverged,
    missing_in_governed: missing,
    added_in_governed: added,
    entries,
  };
}

// ---- OT-24.06: Surface server version that supplied a schema --------------

export function formatSchemaProvenanceLabel(prov?: ToolSchemaProvenance | null): string {
  if (!prov) return 'Schema version unknown';
  const suffix = prov.retained_historical ? ' (retained historical)' : '';
  return `${prov.server_info_name} v${prov.server_version} · MCP ${prov.protocol_version}${suffix}`;
}

// ---- OT-24.07: Validate saved tool arguments against refreshed schemas ----

function typeOfValue(v: unknown): string {
  if (v === null) return 'null';
  if (Array.isArray(v)) return 'array';
  if (typeof v === 'number') return Number.isInteger(v) ? 'integer' : 'number';
  return typeof v;
}

function matchesSchemaType(expected: string, v: unknown): boolean {
  switch (expected) {
    case 'null':
      return v === null;
    case 'boolean':
      return typeof v === 'boolean';
    case 'integer':
      return typeof v === 'number' && Number.isInteger(v);
    case 'number':
      return typeof v === 'number' && Number.isFinite(v);
    case 'string':
      return typeof v === 'string';
    case 'array':
      return Array.isArray(v);
    case 'object':
      return v !== null && typeof v === 'object' && !Array.isArray(v);
    default:
      return true;
  }
}

function validateNode(path: string, schema: unknown, value: unknown, issues: SavedArgIssue[]): void {
  if (!schema || typeof schema !== 'object' || Array.isArray(schema)) return;
  const s = schema as Record<string, unknown>;

  if (s.type !== undefined) {
    const allowed = Array.isArray(s.type)
      ? s.type.filter((t): t is string => typeof t === 'string')
      : typeof s.type === 'string'
        ? [s.type]
        : [];
    if (allowed.length > 0 && !allowed.some((t) => matchesSchemaType(t, value))) {
      const actual = typeOfValue(value);
      issues.push({
        path,
        code: 'type_mismatch',
        expected: allowed.join(' | '),
        actual,
        message: `Field '${path}' expected ${allowed.join(' | ')}, got ${actual}.`,
      });
      return;
    }
  }

  if (Array.isArray(s.enum)) {
    const target = canonicalJson(value);
    if (!s.enum.some((e) => canonicalJson(e) === target)) {
      const allowedStr = s.enum.map((e) => JSON.stringify(e)).join(', ');
      issues.push({
        path,
        code: 'enum_mismatch',
        expected: `[${allowedStr}]`,
        actual: JSON.stringify(value),
        message: `Field '${path}' value ${JSON.stringify(value)} is not in allowed enum [${allowedStr}].`,
      });
    }
  }

  if (typeof value === 'string') {
    // Count Unicode scalar code points (matching JSON Schema & Rust `.chars().count()`, OT-24.07).
    const charCount = Array.from(value).length;
    if (typeof s.minLength === 'number' && charCount < s.minLength) {
      issues.push({
        path,
        code: 'min_length',
        expected: `>= ${s.minLength} chars`,
        actual: `${charCount} chars`,
        message: `Field '${path}' must be at least ${s.minLength} characters.`,
      });
    }
    if (typeof s.maxLength === 'number' && charCount > s.maxLength) {
      issues.push({
        path,
        code: 'max_length',
        expected: `<= ${s.maxLength} chars`,
        actual: `${charCount} chars`,
        message: `Field '${path}' must be at most ${s.maxLength} characters.`,
      });
    }
  }

  if (typeof value === 'number') {
    if (typeof s.minimum === 'number' && value < s.minimum) {
      issues.push({
        path,
        code: 'minimum',
        expected: `>= ${s.minimum}`,
        actual: String(value),
        message: `Field '${path}' must be >= ${s.minimum}.`,
      });
    }
    if (typeof s.maximum === 'number' && value > s.maximum) {
      issues.push({
        path,
        code: 'maximum',
        expected: `<= ${s.maximum}`,
        actual: String(value),
        message: `Field '${path}' must be <= ${s.maximum}.`,
      });
    }
  }

  if (value !== null && typeof value === 'object' && !Array.isArray(value)) {
    const obj = value as Record<string, unknown>;
    const props =
      s.properties && typeof s.properties === 'object' && !Array.isArray(s.properties)
        ? (s.properties as Record<string, unknown>)
        : {};
    if (Array.isArray(s.required)) {
      for (const req of s.required) {
        if (typeof req === 'string' && !(req in obj)) {
          const cp = path === '$' ? req : `${path}.${req}`;
          issues.push({
            path: cp,
            code: 'missing_required',
            expected: 'present',
            actual: 'missing',
            message: `Missing required argument '${cp}'.`,
          });
        }
      }
    }
    for (const [k, v] of Object.entries(obj)) {
      const cp = path === '$' ? k : `${path}.${k}`;
      if (k in props) {
        validateNode(cp, props[k], v, issues);
      } else if (s.additionalProperties === false) {
        issues.push({
          path: cp,
          code: 'additional_property',
          expected: 'no unknown keys',
          actual: k,
          message: `Argument '${cp}' is no longer accepted by the refreshed schema.`,
        });
      }
    }
  }

  if (Array.isArray(value) && s.items) {
    value.forEach((item, idx) => validateNode(`${path}[${idx}]`, s.items, item, issues));
  }
}

export function validateSavedArguments(
  toolName: string,
  refreshedSchema: unknown,
  savedArgs: unknown,
  serverVersion?: string | null,
): SavedArgsValidationReport {
  const issues: SavedArgIssue[] = [];
  if (savedArgs === null || typeof savedArgs !== 'object' || Array.isArray(savedArgs)) {
    issues.push({
      path: '$',
      code: 'root_not_object',
      expected: 'object',
      actual: typeOfValue(savedArgs),
      message: `Saved arguments for '${toolName}' must be a JSON object.`,
    });
  } else {
    validateNode('$', refreshedSchema, savedArgs, issues);
  }
  const valid = issues.length === 0;
  return {
    tool_name: toolName,
    server_version: serverVersion ?? null,
    valid,
    executed: false,
    decision: valid ? 'allowed' : 'refused',
    summary: valid
      ? `Saved arguments for '${toolName}' match the refreshed schema.`
      : `Refused '${toolName}' before execution: ${issues.length} argument issue(s) against refreshed schema.`,
    issues,
  };
}

// Re-export alias conflict detection (OT-24.13) and turn-boundary refresh queue (OT-24.28).
export {
  CatalogRefreshQueueController,
  canonicalServerTarget,
  checkAliasDispatch,
  detectServerAliasConflicts,
  normalizeServerAlias,
  type AliasConflictKind,
  type AliasConflictReport,
  type AliasServerInput,
  type CatalogRefreshQueueSnapshot,
  type CatalogRefreshStatus,
  type QueuedCatalogRefresh,
  type ServerAliasConflict,
  type TurnBoundaryDecision,
} from './catalogQueue.ts';

export function migrationReadinessBadge(
  readiness: CatalogMigrationComparison['readiness'],
): { tone: BadgeTone; label: string } {
  switch (readiness) {
    case 'ready':
      return { tone: 'ok', label: 'Ready to migrate' };
    case 'needs_review':
      return { tone: 'warn', label: 'Review restrictions' };
    case 'blocked':
      return { tone: 'bad', label: 'Blocked by drift' };
  }
}
