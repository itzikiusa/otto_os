// Desktop & telemetry reliability diagnostics (OT-38.18, OT-38.21, OT-38.22,
// OT-38.23, OT-38.24, OT-38.27, OT-38.28).
//
// Pure, self-contained TypeScript module (zero raw JSON.parse) mirroring
// `crates/otto-telemetry-collector/src/{resource,diagnostics}.rs` and
// `apps/desktop/src-tauri/src/startup.rs`.

import type { CpuWorkloadSplit, ViewMemoryGrowth, OperationLatencyDelta, UpgradeLatencyComparison, StorageTimingSplit } from '../../lib/api/types/events';
export type { CpuWorkloadSplit, ViewMemoryGrowth, OperationLatencyDelta, UpgradeLatencyComparison, StorageTimingSplit } from '../../lib/api/types/events';
import type { StartupPhaseRecord, StartupSummary } from './startupTracker';

function percentile(sorted: number[], p: number): number {
  if (sorted.length === 0) return 0;
  const idx = Math.min(sorted.length - 1, Math.round((sorted.length - 1) * p));
  return sorted[idx];
}

function maskPreview(token: string): string {
  if (token.length <= 6) return '***';
  return `${token.slice(0, 4)}…${token.slice(-3)}`;
}

export interface RedactionHit {
  rule: 'secret' | 'path' | 'email' | 'url';
  before_masked: string;
  after: string;
}

/** Strip secrets, home paths, emails, and URLs so diagnostics never leak
 *  user document content or credentials (OT-38.18, OT-38.27). */
export function redactDiagnosticString(raw: string): { text: string; hits: RedactionHit[] } {
  const hits: RedactionHit[] = [];
  const words: string[] = [];
  for (const token of raw.trim().split(/\s+/).filter(Boolean)) {
    const lower = token.toLowerCase();
    if (
      lower.startsWith('bearer') ||
      lower.startsWith('sk-') ||
      lower.startsWith('ghp_') ||
      lower.startsWith('xoxb-') ||
      lower.includes('token=') ||
      lower.includes('secret=') ||
      lower.includes('password=')
    ) {
      hits.push({ rule: 'secret', before_masked: maskPreview(token), after: '[redacted-secret]' });
      words.push('[redacted-secret]');
    } else if (
      token.startsWith('/Users/') ||
      token.startsWith('/home/') ||
      token.startsWith('~/') ||
      token.includes('/Users/')
    ) {
      hits.push({ rule: 'path', before_masked: maskPreview(token), after: '[redacted-path]' });
      words.push('[redacted-path]');
    } else if (token.includes('@') && token.includes('.')) {
      hits.push({ rule: 'email', before_masked: maskPreview(token), after: '[redacted-email]' });
      words.push('[redacted-email]');
    } else if (lower.startsWith('http://') || lower.startsWith('https://')) {
      hits.push({ rule: 'url', before_masked: maskPreview(token), after: '[redacted-url]' });
      words.push('[redacted-url]');
    } else {
      words.push(token);
    }
  }
  return { text: words.join(' '), hits };
}

// ============================================================================
// OT-38.18: Collect opt-in startup diagnostics without user document content
// ============================================================================

export interface StartupDiagnosticsBundle {
  schema_version: number;
  captured_at: number;
  app_version: string;
  launch_kind: StartupSummary['launch_kind'];
  cold_launch_ms: number | null;
  first_interaction_ms: number | null;
  slowest_phase: string | null;
  slowest_phase_ms: number;
  reopen_count: number;
  phases: StartupPhaseRecord[];
  active_pane_first: boolean;
  indexing_state: StartupSummary['indexing_state'];
  content_excluded: true;
  redacted_fields: string[];
}

/** Build a content-free startup diagnostics bundle ONLY when the user has
 *  explicitly opted in (OT-38.18). Returns `null` when opt-in is disabled. */
export function buildOptInStartupDiagnostics(
  optIn: boolean,
  summary: StartupSummary,
  appVersion: string,
  capturedAt = Math.floor(Date.now() / 1000),
): StartupDiagnosticsBundle | null {
  if (!optIn) return null;
  const redacted_fields: string[] = [];
  const phases: StartupPhaseRecord[] = summary.phases.map((p) => {
    if (!p.detail) return { ...p };
    const { text, hits } = redactDiagnosticString(p.detail);
    if (hits.length > 0) redacted_fields.push(`phase:${p.phase}.detail`);
    return { ...p, detail: text };
  });
  return {
    schema_version: 1,
    captured_at: capturedAt,
    app_version: appVersion,
    launch_kind: summary.launch_kind,
    cold_launch_ms: summary.cold_launch_ms,
    first_interaction_ms: summary.first_interaction_ms,
    slowest_phase: summary.slowest_phase,
    slowest_phase_ms: summary.slowest_phase_ms,
    reopen_count: summary.reopen_count,
    phases,
    active_pane_first: summary.active_pane_first,
    indexing_state: summary.indexing_state,
    content_excluded: true,
    redacted_fields,
  };
}

// ============================================================================
// OT-38.21: Report time spent reconnecting restored sessions
// ============================================================================

export {
  summarizeSessionReconnects,
  type SessionReconnectSample,
  type SessionReconnectSummary,
} from '../../lib/wsReliability.ts';

// ============================================================================
// OT-38.22: Separate daemon CPU usage from child-agent workload
// ============================================================================

export interface ProcessResourceSample {
  process: string;
  cpu_percent: number | null;
  rss_mb?: number | null;
  cmdline?: string | null;
}

export function classifyChildAgentProcess(
  name: string,
  cmdline?: string | null,
): string | null {
  const ln = name.toLowerCase();
  const lc = (cmdline ?? '').toLowerCase();
  const pairs: Array<[string, string]> = [
    ['claude', 'child-agent:claude'],
    ['codex', 'child-agent:codex'],
    ['gemini', 'child-agent:gemini'],
    ['opencode', 'child-agent:opencode'],
    ['aider', 'child-agent:aider'],
    ['agent-pty', 'child-agent:pty'],
  ];
  for (const [needle, bucket] of pairs) {
    if (ln.includes(needle) || lc.includes(needle)) return bucket;
  }
  if (ln.startsWith('child-agent') || ln.startsWith('agent-')) return 'child-agent:other';
  return null;
}

export function computeCpuWorkloadSplit(samples: ProcessResourceSample[]): CpuWorkloadSplit {
  let daemon = 0;
  let childAgent = 0;
  let desktopUi = 0;
  let other = 0;
  const perAgent: Record<string, number> = {};

  for (const s of samples) {
    if (s.cpu_percent == null || !Number.isFinite(s.cpu_percent) || s.cpu_percent < 0) continue;
    const p = s.process;
    if (p === 'ottod' || p === 'daemon') {
      daemon += s.cpu_percent;
    } else {
      const agentBucket = classifyChildAgentProcess(p, s.cmdline);
      if (agentBucket) {
        childAgent += s.cpu_percent;
        perAgent[agentBucket] = (perAgent[agentBucket] ?? 0) + s.cpu_percent;
      } else if (
        p === 'desktop' ||
        p === 'ui-webcontent' ||
        p === 'ui-gpu' ||
        p === 'ui-network'
      ) {
        desktopUi += s.cpu_percent;
      } else if (p !== 'host') {
        other += s.cpu_percent;
      }
    }
  }

  const total = daemon + childAgent + desktopUi + other;
  return {
    daemon_cpu_percent: daemon,
    child_agent_cpu_percent: childAgent,
    desktop_ui_cpu_percent: desktopUi,
    other_cpu_percent: other,
    total_cpu_percent: total,
    child_agent_share_percent: total > 0 ? (childAgent / total) * 100 : 0,
    per_agent_cpu_percent: perAgent,
  };
}

// ============================================================================
// OT-38.23: Show memory growth per long-lived view during diagnostics
// ============================================================================

export interface ViewMemorySample {
  view_id: string;
  route: string;
  timestamp_secs: number;
  rss_mb: number;
}

export function analyzeViewMemoryGrowth(samples: ViewMemorySample[]): ViewMemoryGrowth[] {
  const byView = new Map<string, ViewMemorySample[]>();
  for (const s of samples) {
    const arr = byView.get(s.view_id);
    if (arr) arr.push(s);
    else byView.set(s.view_id, [s]);
  }
  const out: ViewMemoryGrowth[] = [];
  for (const [view_id, list] of byView.entries()) {
    list.sort((a, b) => a.timestamp_secs - b.timestamp_secs);
    const first = list[0];
    const last = list[list.length - 1];
    const duration_secs = Math.max(0, last.timestamp_secs - first.timestamp_secs);
    const delta_mb = last.rss_mb - first.rss_mb;
    const growth_mb_per_hour = duration_secs > 0 ? (delta_mb * 3600) / duration_secs : 0;
    out.push({
      view_id,
      route: last.route,
      baseline_mb: first.rss_mb,
      current_mb: last.rss_mb,
      delta_mb,
      growth_mb_per_hour,
      sample_count: list.length,
      duration_secs,
      flagged_growth: delta_mb >= 32 && growth_mb_per_hour >= 15,
    });
  }
  out.sort((a, b) => b.delta_mb - a.delta_mb);
  return out;
}

// ============================================================================
// OT-38.24: Compare interaction latency before and after an upgrade
// ============================================================================

export interface VersionLatencyOp {
  operation: string;
  p50_ms: number;
  p95_ms: number;
  samples: number;
}

export function compareUpgradeLatency(
  beforeVersion: string,
  beforeOps: VersionLatencyOp[],
  afterVersion: string,
  afterOps: VersionLatencyOp[],
): UpgradeLatencyComparison {
  const beforeMap = new Map(beforeOps.map((o) => [o.operation, o]));
  const operations: OperationLatencyDelta[] = [];
  let regressed_count = 0;
  let improved_count = 0;

  for (const after of afterOps) {
    const before = beforeMap.get(after.operation);
    if (!before) continue;
    const delta_p50_ms = after.p50_ms - before.p50_ms;
    const delta_p95_ms = after.p95_ms - before.p95_ms;
    const pct_change_p95 = before.p95_ms > 0 ? (delta_p95_ms / before.p95_ms) * 100 : 0;
    let status: OperationLatencyDelta['status'] = 'neutral';
    if (delta_p95_ms >= 10 && pct_change_p95 >= 15) {
      status = 'regressed';
      regressed_count += 1;
    } else if (delta_p95_ms <= -10 && pct_change_p95 <= -15) {
      status = 'improved';
      improved_count += 1;
    }
    operations.push({
      operation: after.operation,
      before_p50_ms: before.p50_ms,
      after_p50_ms: after.p50_ms,
      delta_p50_ms,
      before_p95_ms: before.p95_ms,
      after_p95_ms: after.p95_ms,
      delta_p95_ms,
      pct_change_p95,
      status,
    });
  }

  operations.sort((a, b) => b.delta_p95_ms - a.delta_p95_ms);
  const verdict =
    regressed_count > 0 ? 'regressed' : improved_count > 0 ? 'improved' : 'neutral';

  return {
    before_version: beforeVersion,
    after_version: afterVersion,
    verdict,
    regressed_count,
    improved_count,
    operations,
  };
}

// ============================================================================
// OT-38.27: Local diagnostic summary with component health, last successful
// contact, and a redaction preview
// ============================================================================

export type ComponentStatus = 'healthy' | 'degraded' | 'offline' | 'disabled';

export interface ComponentHealthEntry {
  component: string;
  status: ComponentStatus;
  last_successful_contact_at: number | null;
  detail: string;
}

export interface RedactionSample {
  field: string;
  rule: RedactionHit['rule'];
  before_masked: string;
  after: string;
}

export interface RedactionPreview {
  total_redactions: number;
  counts_by_rule: Record<string, number>;
  samples: RedactionSample[];
}

export interface LocalDiagnosticSummary {
  generated_at: number;
  app_version: string;
  daemon_version: string | null;
  components: ComponentHealthEntry[];
  redaction_preview: RedactionPreview;
}

export function buildLocalDiagnosticSummary(opts: {
  appVersion: string;
  daemonVersion: string | null;
  components: ComponentHealthEntry[];
  generatedAt?: number;
}): LocalDiagnosticSummary {
  const counts_by_rule: Record<string, number> = {};
  const samples: RedactionSample[] = [];
  let total_redactions = 0;

  const components = opts.components.map((entry) => {
    const { text, hits } = redactDiagnosticString(entry.detail);
    for (const hit of hits) {
      total_redactions += 1;
      counts_by_rule[hit.rule] = (counts_by_rule[hit.rule] ?? 0) + 1;
      if (samples.length < 12) {
        samples.push({
          field: `${entry.component}.detail`,
          rule: hit.rule,
          before_masked: hit.before_masked,
          after: hit.after,
        });
      }
    }
    return { ...entry, detail: text };
  });

  return {
    generated_at: opts.generatedAt ?? Math.floor(Date.now() / 1000),
    app_version: opts.appVersion,
    daemon_version: opts.daemonVersion,
    components,
    redaction_preview: {
      total_redactions,
      counts_by_rule,
      samples,
    },
  };
}

export function formatDiagnosticSummaryText(summary: LocalDiagnosticSummary): string {
  const lines = [
    `Otto Local Diagnostic Summary (app v${summary.app_version}, daemon ${summary.daemon_version ?? 'offline'})`,
    `Generated: ${new Date(summary.generated_at * 1000).toISOString()}`,
    `Redactions applied: ${summary.redaction_preview.total_redactions}`,
    '',
    'Components:',
  ];
  for (const c of summary.components) {
    const contact =
      c.last_successful_contact_at != null
        ? new Date(c.last_successful_contact_at * 1000).toISOString()
        : 'never';
    lines.push(`- ${c.component}: ${c.status} (last contact: ${contact}) — ${c.detail}`);
  }
  return lines.join('\n');
}

// ============================================================================
// OT-38.28: Report time spent waiting for local state writes separately from
// query execution
// ============================================================================

export type StorageTimingKind = 'state_write_wait' | 'query_execution';

export interface StorageTimingSample {
  operation: string;
  kind?: StorageTimingKind;
  duration_ms: number;
}

export function classifyStorageOperation(operation: string): StorageTimingKind | null {
  const lower = operation.toLowerCase();
  if (
    lower.includes('write_wait') ||
    lower.includes('lock_wait') ||
    lower.includes('wal_wait') ||
    lower.includes('state.write.wait') ||
    lower.includes('sqlite.busy')
  ) {
    return 'state_write_wait';
  }
  if (
    lower.includes('query') ||
    lower.includes('select') ||
    lower.includes('sqlite.exec') ||
    lower.includes('db.read') ||
    lower.includes('clickhouse.')
  ) {
    return 'query_execution';
  }
  return null;
}

export function splitStorageTimings(samples: StorageTimingSample[]): StorageTimingSplit {
  const writeWaits: number[] = [];
  const queryExecs: number[] = [];

  for (const s of samples) {
    if (!Number.isFinite(s.duration_ms) || s.duration_ms < 0) continue;
    const kind = s.kind ?? classifyStorageOperation(s.operation);
    if (kind === 'state_write_wait') writeWaits.push(s.duration_ms);
    else if (kind === 'query_execution') queryExecs.push(s.duration_ms);
  }

  writeWaits.sort((a, b) => a - b);
  queryExecs.sort((a, b) => a - b);

  const write_wait_total_ms = writeWaits.reduce((a, b) => a + b, 0);
  const query_exec_total_ms = queryExecs.reduce((a, b) => a + b, 0);
  const combined = write_wait_total_ms + query_exec_total_ms;
  const write_wait_share_percent = combined > 0 ? (write_wait_total_ms / combined) * 100 : 0;
  const bottleneck =
    write_wait_share_percent >= 50
      ? 'local_state_write_wait'
      : query_exec_total_ms > 0
        ? 'query_execution'
        : 'none';

  return {
    write_wait_count: writeWaits.length,
    write_wait_total_ms,
    write_wait_p50_ms: percentile(writeWaits, 0.5),
    write_wait_p95_ms: percentile(writeWaits, 0.95),
    query_exec_count: queryExecs.length,
    query_exec_total_ms,
    query_exec_p50_ms: percentile(queryExecs, 0.5),
    query_exec_p95_ms: percentile(queryExecs, 0.95),
    write_wait_share_percent,
    bottleneck,
  };
}
