// MCP governance diagnostics: latency splits, scrubbed Code Mode intermediates,
// failed expression links, dry-run boundary clarity, policy failure rollups,
// discovery vs invocation costs, minimal scrubbed support export, and tail latency.
// Covers: OT-24.08, OT-24.09, OT-24.10, OT-24.11, OT-24.15, OT-24.24, OT-24.25, OT-24.29.

import { safeJsonParseResult } from '../../lib/safeJson.ts';
import type {
  McpCallLatencyBreakdown as CallLatencyBreakdown,
  McpPolicyFailureBucket as PolicyFailureBucket,
  McpAuthzFailureSummary as AuthzFailureSummary,
  McpServerCostRow as ServerCostRow,
  McpDiscoveryVsInvocationCostSummary as DiscoveryVsInvocationCostSummary,
  McpScrubbedSupportExport as ScrubbedSupportExport,
  McpToolTailLatencyRow as ToolTailLatencyRow,
} from '../../lib/api/types/mcp-operations';

export type {
  CallLatencyBreakdown,
  PolicyFailureBucket,
  AuthzFailureSummary,
  ServerCostRow,
  DiscoveryVsInvocationCostSummary,
  ScrubbedSupportExport,
  ToolTailLatencyRow,
};

// ---- Secret scrubbing helper for client-side preview & export -------------

const SECRET_KEY_RE = /(api[_-]?key|token|secret|password|passwd|authorization|cookie|private[_-]?key|bearer)/i;
const SECRET_VALUE_RE = /\b(sk-[A-Za-z0-9_-]{10,}|ghp_[A-Za-z0-9]{16,}|gho_[A-Za-z0-9]{16,}|xox[baprs]-[A-Za-z0-9-]{10,}|Bearer\s+[A-Za-z0-9._-]{10,})\b/g;
const LOCAL_PATH_RE = /(\/Users\/[^\s"',)\]]+|\/home\/[^\s"',)\]]+|C:\\Users\\[^\s"',)\]]+)/g;

export function scrubTextForSupport(raw: string): { value: string; redactions: number } {
  let redactions = 0;
  let out = raw.replace(SECRET_VALUE_RE, () => {
    redactions += 1;
    return '[redacted]';
  });
  out = out.replace(LOCAL_PATH_RE, () => {
    redactions += 1;
    return '<redacted-path>';
  });
  return { value: out, redactions };
}

export function scrubValueForInspection(
  input: unknown,
  depth = 0,
): { value: unknown; redactions: number; truncated: boolean } {
  if (depth > 6) return { value: '<truncated>', redactions: 0, truncated: true };
  if (typeof input === 'string') {
    const scrubbed = scrubTextForSupport(input);
    if (scrubbed.value.length > 256) {
      return { value: `${scrubbed.value.slice(0, 256)}…`, redactions: scrubbed.redactions, truncated: true };
    }
    return { value: scrubbed.value, redactions: scrubbed.redactions, truncated: false };
  }
  if (Array.isArray(input)) {
    let redactions = 0;
    let truncated = input.length > 16;
    const slice = input.slice(0, 16);
    const out = slice.map((item) => {
      const r = scrubValueForInspection(item, depth + 1);
      redactions += r.redactions;
      truncated = truncated || r.truncated;
      return r.value;
    });
    if (input.length > 16) out.push(`… (${input.length - 16} more item(s))`);
    return { value: out, redactions, truncated };
  }
  if (input !== null && typeof input === 'object') {
    let redactions = 0;
    let truncated = false;
    const out: Record<string, unknown> = {};
    const entries = Object.entries(input as Record<string, unknown>);
    if (entries.length > 24) truncated = true;
    for (const [k, v] of entries.slice(0, 24)) {
      const scrubbedKey = scrubTextForSupport(k);
      const outKey = scrubbedKey.value;
      redactions += scrubbedKey.redactions;
      if (SECRET_KEY_RE.test(k) && typeof v === 'string' && v.length > 0) {
        out[outKey] = '[redacted]';
        redactions += 1;
      } else {
        const r = scrubValueForInspection(v, depth + 1);
        out[outKey] = r.value;
        redactions += r.redactions;
        truncated = truncated || r.truncated;
      }
    }
    return { value: out, redactions, truncated };
  }
  return { value: input, redactions: 0, truncated: false };
}

// ---- OT-24.08: Call latency split (approval / queue / execution) ----------

export function latencySplitShares(row: CallLatencyBreakdown): {
  approvalPct: number;
  queuePct: number;
  executionPct: number;
} {
  const exec = row.executed ? row.execution_ms : 0;
  const total = row.approval_wait_ms + row.queue_wait_ms + exec;
  if (total <= 0) return { approvalPct: 0, queuePct: 0, executionPct: 0 };
  const approvalPct = Math.round((row.approval_wait_ms / total) * 100);
  const queuePct = Math.round((row.queue_wait_ms / total) * 100);
  const executionPct = Math.max(0, 100 - approvalPct - queuePct);
  return { approvalPct, queuePct, executionPct };
}

// ---- OT-24.09 & OT-24.10: Code Mode intermediates & failure linking -------

export interface IntermediateValueTrace {
  step_index: number;
  call_index?: number | null;
  tool: string;
  decision: string;
  executed: boolean;
  scrubbed_value: unknown;
  redaction_count: number;
  truncated: boolean;
  byte_size: number;
}

export interface ExpressionFailureLink {
  expression: string;
  error_message: string;
  origin_call_index?: number | null;
  origin_tool: string;
  origin_decision: string;
  origin_executed: boolean;
  origin_result_scrubbed: unknown;
}

export function buildIntermediateTrace(
  stepIndex: number,
  callIndex: number | null,
  tool: string,
  decision: string,
  executed: boolean,
  rawValue: unknown,
): IntermediateValueTrace {
  const scrubbed = scrubValueForInspection(rawValue);
  const serialized = JSON.stringify(scrubbed.value) ?? 'null';
  return {
    step_index: stepIndex,
    call_index: callIndex,
    tool,
    decision,
    executed,
    scrubbed_value: scrubbed.value,
    redaction_count: scrubbed.redactions,
    truncated: scrubbed.truncated,
    byte_size: serialized.length,
  };
}

export function linkFailedExpressionToToolResult(
  expression: string,
  errorMessage: string,
  trace: IntermediateValueTrace,
): ExpressionFailureLink {
  return {
    expression,
    error_message: errorMessage,
    origin_call_index: trace.call_index ?? null,
    origin_tool: trace.tool,
    origin_decision: trace.decision,
    origin_executed: trace.executed,
    origin_result_scrubbed: trace.scrubbed_value,
  };
}

// ---- OT-24.11: Dry-run simulation vs unchecked downstream boundary --------

export interface SimulationCheck {
  name: string;
  status: 'passed' | 'blocked' | 'requires_approval' | 'requires_dry_run' | string;
  detail: string;
}

export interface DryRunBoundaryReport {
  executed: boolean;
  mode: string;
  server: string;
  tool: string;
  simulated_decision: 'would_allow' | 'would_require_approval' | 'would_deny' | string;
  arguments_redacted: unknown;
  verified_by_simulation: SimulationCheck[];
  unverified_downstream: string[];
  note: string;
}

export function buildDryRunBoundaryReport(opts: {
  server: string;
  tool: string;
  args: unknown;
  riskLabel: string;
  policyVerdict: 'allow' | 'deny' | 'require_approval' | 'require_dry_run';
  requiresApproval?: boolean;
  capabilitySuspended?: boolean;
}): DryRunBoundaryReport {
  const denied = opts.policyVerdict === 'deny';
  const needsApproval = Boolean(opts.requiresApproval || opts.capabilitySuspended || opts.policyVerdict === 'require_approval');
  const simulatedDecision = denied ? 'would_deny' : needsApproval ? 'would_require_approval' : 'would_allow';
  const scrubbed = scrubValueForInspection(opts.args);

  const verified: SimulationCheck[] = [
    {
      name: 'workspace_and_allowlist',
      status: 'passed',
      detail: `Server '${opts.server}' and tool '${opts.tool}' are reachable in this workspace.`,
    },
    {
      name: 'policy_evaluation',
      status: denied ? 'blocked' : opts.policyVerdict === 'require_approval' ? 'requires_approval' : opts.policyVerdict === 'require_dry_run' ? 'requires_dry_run' : 'passed',
      detail: `Control-plane policy evaluated to '${opts.policyVerdict}' (risk: ${opts.riskLabel}).`,
    },
    {
      name: 'capability_review',
      status: opts.capabilitySuspended ? 'requires_approval' : 'passed',
      detail: opts.capabilitySuspended
        ? 'Tool schema changed since last review; standing permissions are held.'
        : 'Tool capability fingerprint matches reviewed baseline.',
    },
  ];

  return {
    executed: false,
    mode: 'preview',
    server: opts.server,
    tool: opts.tool,
    simulated_decision: simulatedDecision,
    arguments_redacted: scrubbed.value,
    verified_by_simulation: verified,
    unverified_downstream: [
      'Downstream OAuth token freshness and remote server authentication',
      'External service state preconditions (record existence, locks, quotas, rate limits)',
      'Remote server custom argument validation beyond advertised JSON Schema',
      'Downstream execution latency, partial side effects, and network reachability',
    ],
    note: 'Dry run simulated Otto control-plane checks only; the downstream tool was NOT executed.',
  };
}

// ---- OT-24.15: Summarize authorization failures by policy rule ------------

export interface AuditRowLite {
  id: string;
  server_id?: string | null;
  server_name?: string | null;
  tool: string;
  decision: string;
  decision_reason?: string | null;
  ok: boolean;
  error?: string | null;
  latency_ms?: number | null;
  args_redacted_json?: string;
  created_at: string;
}

export interface PolicyRuleLite {
  id: string;
  name: string;
  effect: string;
  reason?: string | null;
}

export function summarizeAuthzFailures(
  rows: AuditRowLite[],
  policies: PolicyRuleLite[] = [],
): AuthzFailureSummary {
  let totalDenied = 0;
  let totalAllowed = 0;
  let totalExecutedOnDenial = 0;
  const map = new Map<
    string,
    {
      rule_name: string;
      category: string;
      count: number;
      executed: number;
      tools: Set<string>;
      sample_reason: string;
      last_seen_at: string | null;
    }
  >();

  for (const r of rows) {
    if (r.decision === 'denied') {
      totalDenied += 1;
      const execHere = r.ok ? 1 : 0;
      totalExecutedOnDenial += execHere;
      const rawReason = r.decision_reason ?? 'denied';
      const idMatch = rawReason.match(/\[policy_id:([^\]]+)\]/);
      const capturedRuleId = idMatch?.[1]?.trim() || null;
      const reason = idMatch ? rawReason.replace(idMatch[0], '').replace(/\s{2,}/g, ' ').trim() : rawReason;
      const lower = reason.toLowerCase();
      let key = `reason:${reason.slice(0, 48)}`;
      let ruleName = reason;
      let category = 'other';

      if (capturedRuleId) {
        const exact = policies.find((p) => p.id === capturedRuleId);
        key = `policy:${capturedRuleId}`;
        ruleName = exact?.name ?? `Policy ${capturedRuleId}`;
        category = 'policy_rule';
      } else {
        const matchingPolicies = policies.filter(
          (p) =>
            p.effect === 'deny' &&
            ((p.reason && reason.includes(p.reason)) || (p.name && reason.includes(p.name))),
        );
        if (matchingPolicies.length === 1) {
          key = `policy:${matchingPolicies[0].id}`;
          ruleName = matchingPolicies[0].name;
          category = 'policy_rule';
        } else if (matchingPolicies.length > 1) {
          key = 'unattributed:ambiguous_policy';
          ruleName = 'Unattributed historical policy denial';
          category = 'unattributed';
        } else if (lower.includes('allowlist')) {
          key = 'gate:workspace_allowlist';
          ruleName = 'Workspace allowlist';
          category = 'allowlist';
        } else if (lower.includes('standing permissions') || lower.includes('capability')) {
          key = 'gate:capability_review';
          ruleName = 'Capability review hold';
          category = 'capability_review';
        } else if (lower.includes('disabled')) {
          key = 'gate:tool_disabled';
          ruleName = 'Tool or server disabled';
          category = 'tool_disabled';
        } else if (lower.includes('resource access') || lower.includes('rbac') || lower.includes('forbidden')) {
          key = 'gate:rbac';
          ruleName = 'Resource access / RBAC';
          category = 'rbac';
        }
      }

      const acc = map.get(key) ?? {
        rule_name: ruleName,
        category,
        count: 0,
        executed: 0,
        tools: new Set<string>(),
        sample_reason: reason,
        last_seen_at: null,
      };
      acc.count += 1;
      acc.executed += execHere;
      acc.tools.add(r.tool);
      if (!acc.last_seen_at || r.created_at > acc.last_seen_at) acc.last_seen_at = r.created_at;
      map.set(key, acc);
    } else if (r.decision === 'allowed' || r.decision === 'approved' || r.decision === 'auto_approved') {
      totalAllowed += 1;
    }
  }

  const buckets: PolicyFailureBucket[] = [...map.entries()]
    .map(([rule_key, acc]) => ({
      rule_key,
      rule_name: acc.rule_name,
      category: acc.category,
      failure_count: acc.count,
      executed_count: acc.executed,
      affected_tools: [...acc.tools].sort(),
      sample_reason: acc.sample_reason,
      last_seen_at: acc.last_seen_at,
    }))
    .sort((a, b) => b.failure_count - a.failure_count || a.rule_name.localeCompare(b.rule_name));

  return {
    total_denied: totalDenied,
    total_allowed: totalAllowed,
    total_executed_on_denial: totalExecutedOnDenial,
    buckets,
  };
}

// ---- OT-24.24: Discovery vs direct invocation costs -----------------------

export interface CostOperationSample {
  kind: 'discovery' | 'invocation' | 'refused';
  server_id?: string | null;
  server_name: string;
  tool?: string | null;
  payload_bytes: number;
  latency_ms: number;
  executed: boolean;
}

const estTokens = (bytes: number): number => Math.ceil(Math.max(0, bytes) / 4);

export function summarizeDiscoveryVsInvocationCosts(
  samples: CostOperationSample[],
): DiscoveryVsInvocationCostSummary {
  const map = new Map<string, ServerCostRow>();
  let totDiscCalls = 0;
  let totDiscBytes = 0;
  let totInvCalls = 0;
  let totInvBytes = 0;
  let totRefused = 0;

  for (const s of samples) {
    const row = map.get(s.server_name) ?? {
      server_name: s.server_name,
      discovery_calls: 0,
      discovery_bytes: 0,
      discovery_est_tokens: 0,
      invocation_calls: 0,
      invocation_bytes: 0,
      invocation_est_tokens: 0,
      refused_calls: 0,
      discovery_share_pct: 0,
    };
    if (s.kind === 'discovery') {
      row.discovery_calls += 1;
      row.discovery_bytes += s.payload_bytes;
      totDiscCalls += 1;
      totDiscBytes += s.payload_bytes;
    } else if (s.kind === 'refused' || !s.executed) {
      row.refused_calls += 1;
      totRefused += 1;
    } else {
      row.invocation_calls += 1;
      row.invocation_bytes += s.payload_bytes;
      totInvCalls += 1;
      totInvBytes += s.payload_bytes;
    }
    map.set(s.server_name, row);
  }

  const byServer = [...map.values()]
    .map((r) => {
      const total = r.discovery_bytes + r.invocation_bytes;
      return {
        ...r,
        discovery_est_tokens: estTokens(r.discovery_bytes),
        invocation_est_tokens: estTokens(r.invocation_bytes),
        discovery_share_pct: total === 0 ? 0 : Math.round((r.discovery_bytes / total) * 1000) / 10,
      };
    })
    .sort((a, b) => a.server_name.localeCompare(b.server_name));

  const grandTotal = totDiscBytes + totInvBytes;
  return {
    total_discovery_calls: totDiscCalls,
    total_discovery_bytes: totDiscBytes,
    total_discovery_est_tokens: estTokens(totDiscBytes),
    total_invocation_calls: totInvCalls,
    total_invocation_bytes: totInvBytes,
    total_invocation_est_tokens: estTokens(totInvBytes),
    total_refused_calls: totRefused,
    discovery_share_pct: grandTotal === 0 ? 0 : Math.round((totDiscBytes / grandTotal) * 1000) / 10,
    by_server: byServer,
  };
}

// ---- OT-24.25: Export minimal scrubbed failing call for support -----------

export function buildScrubbedSupportExport(row: AuditRowLite): ScrubbedSupportExport {
  const parsedRes = row.args_redacted_json
    ? safeJsonParseResult<unknown>(row.args_redacted_json)
    : { ok: true as const, value: {} };
  const parsedArgs = parsedRes.ok ? parsedRes.value : {};
  const argsKeys =
    parsedArgs !== null && typeof parsedArgs === 'object' && !Array.isArray(parsedArgs)
      ? Object.keys(parsedArgs as Record<string, unknown>)
      : [];
  const scrubbedArgs = scrubValueForInspection(parsedArgs);
  const reasonRes = row.decision_reason ? scrubTextForSupport(row.decision_reason) : null;
  const errRes = row.error ? scrubTextForSupport(row.error) : null;
  const executed = !['denied', 'rejected', 'pending_approval', 'dry_run'].includes(row.decision);

  return {
    format_version: 1,
    exported_at: new Date().toISOString(),
    call_id: row.id,
    tool: row.tool,
    server_name: row.server_name ?? null,
    decision: row.decision,
    executed,
    ok: row.ok,
    decision_reason: reasonRes?.value ?? null,
    error: errRes?.value ?? null,
    latency_ms: row.latency_ms ?? null,
    args_keys:
      scrubbedArgs.value !== null && typeof scrubbedArgs.value === 'object' && !Array.isArray(scrubbedArgs.value)
        ? Object.keys(scrubbedArgs.value as Record<string, unknown>)
        : argsKeys,
    args_scrubbed: scrubbedArgs.value,
    redaction_count: scrubbedArgs.redactions + (reasonRes?.redactions ?? 0) + (errRes?.redactions ?? 0),
    stripped_fields: [
      'caller_user_id',
      'caller_session_id',
      'workspace_id',
      'secret_headers',
      'secret_env',
      'local_paths',
    ],
  };
}

// ---- OT-24.29: Tail latency & request volume alongside avg duration -------

function nearestRank(sorted: number[], pct: number): number {
  if (sorted.length === 0) return 0;
  const rank = Math.ceil((pct / 100) * sorted.length);
  return sorted[Math.min(sorted.length - 1, Math.max(0, rank - 1))];
}

export function computeTailLatencyStats(rows: AuditRowLite[]): ToolTailLatencyRow[] {
  const groups = new Map<
    string,
    {
      server_id: string | null;
      server_name: string | null;
      tool: string;
      volume: number;
      executed: number;
      refused: number;
      errors: number;
      latencies: number[];
    }
  >();

  for (const r of rows) {
    const key = `${r.server_id ?? ''}::${r.tool}`;
    const acc = groups.get(key) ?? {
      server_id: r.server_id ?? null,
      server_name: r.server_name ?? null,
      tool: r.tool,
      volume: 0,
      executed: 0,
      refused: 0,
      errors: 0,
      latencies: [],
    };
    acc.volume += 1;
    if (r.decision === 'denied' || r.decision === 'rejected') {
      acc.refused += 1;
    } else if (r.decision === 'allowed' || r.decision === 'approved' || r.decision === 'auto_approved') {
      acc.executed += 1;
      if (!r.ok) acc.errors += 1;
      if (typeof r.latency_ms === 'number' && Number.isFinite(r.latency_ms) && r.latency_ms >= 0) {
        acc.latencies.push(r.latency_ms);
      }
    }
    groups.set(key, acc);
  }

  return [...groups.values()]
    .map((acc) => {
      const sorted = [...acc.latencies].sort((a, b) => a - b);
      const avg =
        sorted.length === 0
          ? 0
          : Math.round((sorted.reduce((sum, x) => sum + x, 0) / sorted.length) * 10) / 10;
      return {
        server_id: acc.server_id,
        server_name: acc.server_name,
        tool: acc.tool,
        request_volume: acc.volume,
        executed_count: acc.executed,
        refused_count: acc.refused,
        error_count: acc.errors,
        avg_latency_ms: avg,
        p50_latency_ms: nearestRank(sorted, 50),
        p95_latency_ms: nearestRank(sorted, 95),
        p99_latency_ms: nearestRank(sorted, 99),
        max_latency_ms: sorted.length ? sorted[sorted.length - 1] : 0,
      };
    })
    .sort((a, b) => b.request_volume - a.request_volume || a.tool.localeCompare(b.tool));
}
