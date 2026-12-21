// Performance, replay, branch coverage, timing, retry cost, sanitized report,
// and staggered retry helpers for Thread Flows Pass 5 (OT-06.14 .. OT-06.32).

import type { FlowRunSnapshot, ThreadFlowCheck, ThreadFlowTask } from '../../../lib/api/types';
import type {
  ChangedBranchCoverage,
  ChangedBranchLocation,
  CriterionRetryCost,
  ExcludedReplaySample,
  FileBlockEvent,
  ReplayExclusionImpact,
  ResourceUsagePoint,
  RetryStaggerSchedule,
  RetryStaggerSlot,
  SanitizedCompactReport,
  SpeedupResourceComparison,
  StartupVarianceReport,
  StepTimeBreakdown,
  TaskSplitSuggestion,
  TimeBreakdownReport,
} from './flowInsightsTypes.ts';

function median(values: number[]): number {
  const sorted = values.filter((v) => Number.isFinite(v)).sort((a, b) => a - b);
  if (!sorted.length) return 0;
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 !== 0 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
}

function cvPct(values: number[]): number {
  const finite = values.filter((v) => Number.isFinite(v));
  if (finite.length < 2) return 0;
  const mean = finite.reduce((s, v) => s + v, 0) / finite.length;
  if (Math.abs(mean) < 1e-9) return 0;
  const variance = finite.reduce((s, v) => s + (v - mean) * (v - mean), 0) / finite.length;
  return (Math.sqrt(variance) / Math.abs(mean)) * 100;
}

/** OT-06.14: Flag a performance result dominated by startup variance. */
export function analyzeStartupVariance(metricName: string, samplesMs: number[]): StartupVarianceReport {
  const finite = samplesMs.filter((v) => Number.isFinite(v) && v >= 0);
  if (!finite.length) {
    return {
      metric_name: metricName,
      sample_count: 0,
      cold_first_ms: 0,
      steady_median_ms: 0,
      startup_ratio: 1,
      overall_cv_pct: 0,
      steady_cv_pct: 0,
      dominated_by_startup_variance: false,
      recommendation: 'Collect at least 3 samples to assess startup variance.',
    };
  }
  const cold = finite[0];
  const steady = finite.length > 1 ? finite.slice(1) : finite;
  const steadyMed = median(steady);
  const ratio = steadyMed > 1e-9 ? cold / steadyMed : 1;
  const overall = cvPct(finite);
  const steadyCv = cvPct(steady);
  const dominated =
    finite.length >= 2 &&
    ((ratio >= 1.75 && overall >= steadyCv * 1.5 + 5) || ratio >= 2.5 || (overall >= 25 && steadyCv <= overall * 0.5));
  return {
    metric_name: metricName,
    sample_count: finite.length,
    cold_first_ms: cold,
    steady_median_ms: steadyMed,
    startup_ratio: Math.round(ratio * 100) / 100,
    overall_cv_pct: Math.round(overall * 10) / 10,
    steady_cv_pct: Math.round(steadyCv * 10) / 10,
    dominated_by_startup_variance: dominated,
    recommendation: dominated
      ? `First sample (${cold.toFixed(1)} ms) is ${ratio.toFixed(2)}x steady-state median (${steadyMed.toFixed(1)} ms). Discard warm-up iterations.`
      : 'Startup variance is within normal bounds.',
  };
}

/** OT-06.15: Quantify how excluded replay samples change the measured speedup. */
export function quantifyReplayExclusions(
  baselineMs: number[],
  candidateMs: number[],
  excluded: { index: number; reason: string }[],
  targetSpeedup: number | null = null,
): ReplayExclusionImpact {
  const n = Math.min(baselineMs.length, candidateMs.length);
  const exMap = new Map(excluded.filter((e) => e.index >= 0 && e.index < n).map((e) => [e.index, e.reason]));
  const allB: number[] = [];
  const allC: number[] = [];
  const incB: number[] = [];
  const incC: number[] = [];
  const rows: ExcludedReplaySample[] = [];
  for (let i = 0; i < n; i++) {
    const b = baselineMs[i];
    const c = candidateMs[i];
    if (!Number.isFinite(b) || !Number.isFinite(c) || b <= 0 || c <= 0) continue;
    allB.push(b);
    allC.push(c);
    const reason = exMap.get(i);
    if (reason !== undefined) rows.push({ index: i, baseline_ms: b, candidate_ms: c, reason });
    else {
      incB.push(b);
      incC.push(c);
    }
  }
  const sp = (bs: number[], cs: number[]): number => {
    const mc = median(cs);
    return mc > 1e-9 ? median(bs) / mc : 0;
  };
  const allSp = sp(allB, allC);
  const incSp = sp(incB, incC);
  const delta = incSp - allSp;
  const deltaPct = allSp > 1e-9 ? (delta / allSp) * 100 : 0;
  return {
    total_samples: allB.length,
    excluded_count: rows.length,
    speedup_all_samples: Math.round(allSp * 1000) / 1000,
    speedup_included_only: Math.round(incSp * 1000) / 1000,
    delta_speedup: Math.round(delta * 1000) / 1000,
    delta_pct: Math.round(deltaPct * 10) / 10,
    target_speedup: targetSpeedup,
    changes_verdict: targetSpeedup !== null && (allSp >= targetSpeedup) !== (incSp >= targetSpeedup),
    excluded: rows,
  };
}

/** OT-06.16: Compare resource use alongside the speedup target. */
export function compareSpeedupAndResources(
  snap: FlowRunSnapshot,
  baselineRes: ResourceUsagePoint | null,
  afterRes: ResourceUsagePoint | null,
): SpeedupResourceComparison | null {
  const check = (snap.checks ?? []).find((c) => c.kind === 'metric' && c.metric);
  if (!check?.metric) return null;
  const m = check.metric;
  const current = m.best ?? [...check.evidence].reverse().find((e) => e.value != null)?.value ?? null;
  const speedup =
    m.baseline && current && m.baseline > 0 && current > 0
      ? m.direction === 'lower'
        ? m.baseline / current
        : current / m.baseline
      : null;
  const targetRatio =
    m.baseline && m.target > 0 ? (m.direction === 'lower' ? m.baseline / m.target : m.target / m.baseline) : null;
  const target_met = current !== null && (m.direction === 'lower' ? current <= m.target : current >= m.target);
  const ramDelta = baselineRes && afterRes ? Math.round((afterRes.ram_used_pct - baselineRes.ram_used_pct) * 10) / 10 : null;
  const cpuDelta = baselineRes && afterRes ? Math.round((afterRes.cpu_load_pct - baselineRes.cpu_load_pct) * 10) / 10 : null;
  const diskDelta = baselineRes && afterRes ? Math.round((afterRes.free_disk_gb - baselineRes.free_disk_gb) * 100) / 100 : null;
  const warnings: string[] = [];
  if (ramDelta !== null && ramDelta >= 15) warnings.push(`RAM +${ramDelta} pp`);
  if (cpuDelta !== null && cpuDelta >= 25) warnings.push(`CPU +${cpuDelta} pp`);
  if (diskDelta !== null && diskDelta <= -5) warnings.push(`Disk ${diskDelta} GB`);
  return {
    metric_name: m.name,
    baseline_value: m.baseline ?? null,
    current_value: current,
    target_value: m.target,
    speedup_ratio: speedup !== null ? Math.round(speedup * 100) / 100 : null,
    target_speedup_ratio: targetRatio !== null ? Math.round(targetRatio * 100) / 100 : null,
    target_met,
    baseline_resources: baselineRes,
    after_resources: afterRes,
    ram_delta_pct: ramDelta,
    cpu_delta_pct: cpuDelta,
    disk_delta_gb: diskDelta,
    resource_regression_warning: warnings.length ? warnings.join(' · ') : null,
  };
}

/** OT-06.18: Measure which changed branches a passing test actually exercised. */
export function measureChangedBranchCoverage(
  diffText: string,
  executedLinesByFile: Record<string, number[]>,
): ChangedBranchCoverage {
  const branches: ChangedBranchLocation[] = [];
  const execSets = new Map(Object.entries(executedLinesByFile).map(([k, v]) => [k, new Set(v)]));
  let file = '';
  let line = 0;
  for (const raw of diffText.split('\n')) {
    if (raw.startsWith('+++ ')) {
      const clean = raw.slice(4).trim();
      file = clean.startsWith('b/') ? clean.slice(2) : clean;
      continue;
    }
    if (raw.startsWith('@@')) {
      const plus = raw.split('+')[1];
      const n = plus ? parseInt(plus, 10) : NaN;
      if (Number.isFinite(n)) line = n;
      continue;
    }
    if (raw.startsWith('--- ') || raw.startsWith('diff --git ') || raw.startsWith('index ')) continue;
    if (raw.startsWith('+')) {
      const t = raw.slice(1).trim();
      let kind: string | null = null;
      if (!t.startsWith('//') && !t.startsWith('#')) {
        if (t.startsWith('else if') || t.includes('} else if')) kind = 'else_if';
        else if (t.startsWith('if ') || t.startsWith('if(') || t.includes(' if ')) kind = 'if';
        else if (t.startsWith('else') || t.includes('} else')) kind = 'else';
        else if (t.startsWith('match ') || t.startsWith('switch ') || t.startsWith('switch(')) kind = 'match';
        else if (t.includes('&&') || t.includes('||')) kind = 'boolean_op';
        else if (t.includes(' ? ') && t.includes(' : ')) kind = 'ternary';
      }
      if (file && kind) {
        branches.push({ file, line, kind, snippet: t.slice(0, 120), exercised: execSets.get(file)?.has(line) ?? false });
      }
      line++;
    } else if (raw.startsWith(' ')) {
      line++;
    }
  }
  const exercised = branches.filter((b) => b.exercised).length;
  return {
    total_changed_branches: branches.length,
    exercised_branches: exercised,
    unexercised_branches: branches.length - exercised,
    coverage_pct: branches.length ? Math.round((exercised * 1000) / branches.length) / 10 : 100,
    branches,
  };
}

/** OT-06.21: Separate queue time (lock wait + scheduler queue wait) from active agent time in flow reports. */
export function computeTimeBreakdown(snap: FlowRunSnapshot, schedulerQueueMs = 0): TimeBreakdownReport {
  const schedSecs = schedulerQueueMs > 0 ? Math.ceil(schedulerQueueMs / 1000) : 0;
  const by_step: StepTimeBreakdown[] = snap.steps.map((s) => {
    const active = s.active_secs ?? 0;
    const lock = s.lock_wait_secs ?? 0;
    const queue = lock;
    const total = active + queue;
    return {
      step_key: s.step_key,
      title: s.title,
      active_secs: active,
      queue_wait_secs: queue,
      lock_wait_secs: lock,
      scheduler_queue_secs: 0,
      active_pct: total ? Math.round((active * 1000) / total) / 10 : 0,
    };
  });
  const active_agent_secs = Math.max(snap.run.metrics?.active_secs ?? 0, by_step.reduce((s, r) => s + r.active_secs, 0));
  const lock_wait_secs = Math.max(snap.run.metrics?.lock_wait_secs ?? 0, by_step.reduce((s, r) => s + (r.lock_wait_secs ?? 0), 0));
  const queue_wait_secs = lock_wait_secs + schedSecs;
  const total_accounted_secs = active_agent_secs + queue_wait_secs;
  const active_pct = total_accounted_secs ? Math.round((active_agent_secs * 1000) / total_accounted_secs) / 10 : 0;
  const queue_pct = total_accounted_secs ? Math.round((100 - active_pct) * 10) / 10 : 0;
  const endMs = Date.parse(snap.run.finished_at ?? snap.run.updated_at);
  const startMs = Date.parse(snap.run.created_at);
  const wall_clock_secs = Number.isFinite(endMs) && Number.isFinite(startMs) ? Math.max(0, Math.floor((endMs - startMs) / 1000)) : 0;
  return {
    active_agent_secs,
    queue_wait_secs,
    lock_wait_secs,
    scheduler_queue_secs: schedSecs,
    scheduler_queue_ms: schedulerQueueMs,
    total_accounted_secs,
    active_pct,
    queue_pct,
    wall_clock_secs,
    by_step,
  };
}

/** OT-06.22: Show the cost of verification retries by criterion without double-counting shared fix tasks. */
export function computeVerificationRetryCosts(snap: FlowRunSnapshot): CriterionRetryCost[] {
  const checks: ThreadFlowCheck[] = snap.checks ?? [];
  const verifTokens = snap.agents
    .filter((a) => a.role === 'skeptic' || a.role === 'fixer')
    .reduce((s, a) => s + (a.tokens_in ?? 0) + (a.tokens_out ?? 0), 0);
  const totalAttempts = checks.reduce((s, c) => s + (c.attempts ?? 0), 0);
  const totalRetryAttempts = checks.reduce((s, c) => s + Math.max(0, (c.attempts ?? 0) - 1), 0);
  const verifierRetryPool = totalAttempts > 0 ? Math.floor((verifTokens * totalRetryAttempts) / totalAttempts) : 0;

  // Allocate each fix task's tokens ONCE across all retried checks linked to it.
  const taskTokenAlloc = new Map<string, number>();
  const sharedChecks = new Set<string>();
  for (const t of snap.tasks) {
    if (t.fix_attempts <= 0 || (t.tokens_used ?? 0) <= 0) continue;
    const linked = checks.filter((c) => (c.attempts ?? 0) > 1 && c.task_ids.includes(t.id));
    if (!linked.length) continue;
    const isShared = linked.length > 1;
    const weightSum = linked.reduce((s, c) => s + Math.max(0, (c.attempts ?? 0) - 1), 0);
    if (weightSum <= 0) continue;
    let distributed = 0;
    linked.forEach((c, idx) => {
      const w = Math.max(0, (c.attempts ?? 0) - 1);
      const share = idx + 1 === linked.length ? (t.tokens_used ?? 0) - distributed : Math.floor(((t.tokens_used ?? 0) * w) / weightSum);
      distributed += share;
      taskTokenAlloc.set(c.id, (taskTokenAlloc.get(c.id) ?? 0) + share);
      if (isShared) sharedChecks.add(c.id);
    });
  }

  const rows: CriterionRetryCost[] = checks.map((c) => {
    const retry_attempts = Math.max(0, (c.attempts ?? 0) - 1);
    const failed_rounds = (c.evidence ?? []).filter((e) => !e.passed).length;
    const verifierShare = retry_attempts > 0 && totalRetryAttempts > 0 ? Math.floor((verifierRetryPool * retry_attempts) / totalRetryAttempts) : 0;
    const taskShare = taskTokenAlloc.get(c.id) ?? 0;
    const estimated_retry_tokens = retry_attempts === 0 ? 0 : verifierShare > 0 ? verifierShare : taskShare;
    return {
      check_id: c.id,
      check_title: c.title,
      total_attempts: c.attempts ?? 0,
      retry_attempts,
      failed_rounds,
      estimated_retry_tokens,
      share_of_retry_cost_pct: 0,
      status: c.status,
      shared_task_tokens: sharedChecks.has(c.id),
    };
  });

  const weightSum = rows.reduce((s, r) => s + (r.estimated_retry_tokens > 0 ? r.estimated_retry_tokens : r.retry_attempts), 0);
  if (weightSum > 0) {
    for (const r of rows) {
      const w = r.estimated_retry_tokens > 0 ? r.estimated_retry_tokens : r.retry_attempts;
      r.share_of_retry_cost_pct = Math.round((w * 1000) / weightSum) / 10;
    }
  }
  return rows.sort((a, b) => b.retry_attempts - a.retry_attempts || b.estimated_retry_tokens - a.estimated_retry_tokens);
}

/** OT-06.23: Suggest splitting tasks repeatedly blocked by the same file (unique failed events only). */
export function suggestTaskSplits(
  tasks: ThreadFlowTask[],
  blockEvents: FileBlockEvent[],
  semanticConflicts: { incoming_task_id: string; passed: boolean; at: string; overlaps: { task_a: string; task_b: string; files_a: string[]; files_b: string[] }[] }[] = [],
): TaskSplitSuggestion[] {
  const byId = new Map(tasks.map((t) => [t.id, t]));
  const hits = new Map<string, { count: number; ids: Set<string> }>();
  const recorded: { file: string; taskId: string; ms: number }[] = [];
  for (const ev of blockEvents) {
    const cur = hits.get(ev.file) ?? { count: 0, ids: new Set<string>() };
    cur.count++;
    cur.ids.add(ev.task_id);
    hits.set(ev.file, cur);
    recorded.push({ file: ev.file, taskId: ev.task_id, ms: Date.parse(ev.at) || 0 });
  }
  for (const sc of semanticConflicts) {
    if (sc.passed) continue;
    const scMs = Date.parse(sc.at) || 0;
    const perFile = new Map<string, Set<string>>();
    for (const ov of sc.overlaps) {
      for (const f of [...ov.files_a, ...ov.files_b]) {
        const set = perFile.get(f) ?? new Set<string>();
        set.add(ov.task_a);
        set.add(ov.task_b);
        perFile.set(f, set);
      }
    }
    for (const [file, ids] of perFile.entries()) {
      const dup = recorded.some((r) => r.file === file && r.taskId === sc.incoming_task_id && Math.abs(r.ms - scMs) <= 60_000);
      const cur = hits.get(file) ?? { count: 0, ids: new Set<string>() };
      if (!dup) cur.count++;
      for (const id of ids) cur.ids.add(id);
      hits.set(file, cur);
    }
  }
  const out: TaskSplitSuggestion[] = [];
  for (const [hotspot_file, { count, ids }] of hits.entries()) {
    if (count < 2) continue;
    const affected_task_ids = [...ids].sort();
    out.push({
      hotspot_file,
      block_count: count,
      affected_task_ids,
      affected_task_titles: affected_task_ids.map((id) => byId.get(id)?.title ?? id),
      suggested_splits: [
        `Extract shared types from '${hotspot_file}' into a prerequisite contract task`,
        `Split downstream edits into disjoint sibling modules after the contract lands`,
      ],
      rationale: `'${hotspot_file}' blocked task progress ${count} times.`,
    });
  }
  return out.sort((a, b) => b.block_count - a.block_count || a.hotspot_file.localeCompare(b.hotspot_file));
}

const GENERIC_HANDLES = new Set(['<user>', 'user', 'users', 'root', 'plan', 'shared', 'public', 'default']);

/** Extract local OS usernames from Unix/Windows home paths inside `text`. */
function extractHomePathUsernames(text: string): string[] {
  const found: string[] = [];
  for (const re of [/\/(?:Users|home)\/([^\s/"'`):,;>]+)/g, /[Cc]:\\Users\\([^\s\\/"'`):,;>]+)/g]) {
    let m: RegExpExecArray | null;
    while ((m = re.exec(text)) !== null) {
      const seg = m[1];
      if (seg && seg !== '<user>') found.push(seg);
    }
  }
  return found;
}

/** Check whether `text` still contains any unredacted local home directory path. */
export function hasUnredactedHomePath(text: string): boolean {
  return (
    /\/Users\/(?!<user>(?:\/|\b))[^\s/"'`):,;>]+/.test(text) ||
    /\/home\/(?!<user>(?:\/|\b))[^\s/"'`):,;>]+/.test(text) ||
    /[Cc]:\\Users\\(?!<user>(?:\\|\b))[^\s\\/"'`):,;>]+/.test(text)
  );
}

/** OT-06.25: Strip local usernames & home paths (including standalone usernames discovered in home paths) for a compact read-only report. */
export function scrubLocalUsernames(text: string, knownHandles: string[] = []): { text: string; count: number } {
  const discovered = extractHomePathUsernames(text);
  let out = text;
  let count = 0;
  const replacers: [RegExp, string][] = [
    [/\/Users\/(?!<user>(?:\/|\b))[^\s/"'`):,;>]+/g, '/Users/<user>'],
    [/\/home\/(?!<user>(?:\/|\b))[^\s/"'`):,;>]+/g, '/home/<user>'],
    [/[Cc]:\\Users\\(?!<user>(?:\\|\b))[^\s\\/"'`):,;>]+/g, 'C:\\Users\\<user>'],
    [/\b(?!<user>@)[A-Za-z0-9._+-]+@([A-Za-z0-9][A-Za-z0-9.-]*)/g, '<user>@$1'],
  ];
  for (const [re, rep] of replacers) {
    const matches = out.match(re);
    if (matches) {
      count += matches.length;
      out = out.replace(re, rep);
    }
  }
  const handles = [
    ...new Set(
      [...knownHandles, ...discovered].filter((h) => h && h.length >= 3 && !GENERIC_HANDLES.has(h.toLowerCase())),
    ),
  ].sort((a, b) => b.length - a.length);
  for (const h of handles) {
    let next = '';
    let i = 0;
    let hits = 0;
    while (i < out.length) {
      if (out.startsWith('<user>', i)) {
        next += '<user>';
        i += '<user>'.length;
      } else if (out.startsWith(h, i)) {
        next += '<user>';
        i += h.length;
        hits++;
      } else {
        next += out[i];
        i++;
      }
    }
    if (hits > 0) {
      out = next;
      count += hits;
    }
  }
  return { text: out, count };
}

/** OT-06.25: Build a compact read-only Markdown report with local usernames removed (deriving handles from cwd, actor fields, and home paths). */
export function buildSanitizedCompactReport(
  snap: FlowRunSnapshot,
  revision: string | null = null,
  extraHandles: string[] = [],
): SanitizedCompactReport {
  const handles = [
    ...extraHandles,
    snap.run.created_by,
    ...extractHomePathUsernames(snap.run.cwd),
    ...(snap.questions ?? []).map((q) => q.answered_by).filter((x): x is string => Boolean(x)),
    ...(snap.checks ?? []).map((c) => c.decision?.by).filter((x): x is string => Boolean(x)),
  ];
  const timing = computeTimeBreakdown(snap);
  const tasks_done = snap.tasks.filter((t) => t.status === 'done').length;
  const checks_passed = (snap.checks ?? []).filter((c) => c.status === 'passed').length;
  const lines = [
    `# Flow Report (Read-Only): ${snap.run.title}`,
    `- Status: \`${snap.run.status}\``,
    `- Directory: \`${snap.run.cwd}\``,
    ...(revision ? [`- Checkpoint revision: \`${revision}\``] : []),
    ...(snap.run.goal ? [`- Goal: ${snap.run.goal}`] : []),
    `- Tasks: ${tasks_done}/${snap.tasks.length} done · Checks: ${checks_passed}/${(snap.checks ?? []).length} passed`,
    `- Time: ${timing.active_agent_secs}s active agent · ${timing.queue_wait_secs}s queue wait`,
    ...(snap.run.summary_markdown ? ['', '## Summary', snap.run.summary_markdown.trim()] : []),
  ];
  const scrubbed = scrubLocalUsernames(lines.join('\n'), handles);
  const titleScrub = scrubLocalUsernames(snap.run.title, handles);
  return {
    run_id: snap.run.id,
    title: titleScrub.text,
    status: snap.run.status,
    revision,
    redacted_usernames_count: scrubbed.count + titleScrub.count,
    tasks_done,
    tasks_total: snap.tasks.length,
    checks_passed,
    checks_total: (snap.checks ?? []).length,
    active_agent_secs: timing.active_agent_secs,
    queue_wait_secs: timing.queue_wait_secs,
    markdown: scrubbed.text,
    generated_at: new Date().toISOString(),
  };
}

/** OT-06.32: Deterministic staggered retry schedule avoiding synchronized bursts. */
export function planStaggeredRetries(
  workerKeys: string[],
  attempt: number,
  baseDelayMs: number,
  minGapMs: number,
  nowMs = Date.now(),
): RetryStaggerSchedule {
  const ordered = [...new Set(workerKeys)].sort();
  const gap = Math.max(1, Math.floor(minGapMs));
  const expBase = Math.min(120_000, Math.max(1, baseDelayMs) * Math.pow(2, Math.min(5, Math.max(0, attempt))));
  const jitterCap = Math.max(1, Math.floor(gap / 2));
  let lastTotal: number | null = null;
  const slots: RetryStaggerSlot[] = ordered.map((worker_key, worker_index) => {
    let hash = 2166136261;
    const seed = `${worker_key}:${attempt}`;
    for (let i = 0; i < seed.length; i++) {
      hash ^= seed.charCodeAt(i);
      hash = Math.imul(hash, 16777619) >>> 0;
    }
    let stagger_offset_ms = worker_index * gap;
    const jitter_ms = hash % jitterCap;
    let total_delay_ms = expBase + stagger_offset_ms + jitter_ms;
    if (lastTotal !== null && total_delay_ms < lastTotal + gap) {
      const bump = lastTotal + gap - total_delay_ms;
      stagger_offset_ms += bump;
      total_delay_ms = lastTotal + gap;
    }
    lastTotal = total_delay_ms;
    return {
      worker_key,
      worker_index,
      attempt,
      base_delay_ms: expBase,
      stagger_offset_ms,
      jitter_ms,
      total_delay_ms,
      scheduled_at: new Date(nowMs + total_delay_ms).toISOString(),
    };
  });
  return { attempt, min_gap_ms: gap, slots };
}
