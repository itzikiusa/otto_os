// Pass 5 CI Workflow Definition Analysis:
// - OT-25.10: Explain conditional jobs skipped by event filters
// - OT-25.11: Highlight changes to pipeline definitions since the last green build
// - OT-25.12: Compare sanitized parameters between manual and triggered builds
// - OT-25.13: Show inherited workflow inputs from reusable definitions
// - OT-25.14: Estimate concurrency consumed by a proposed matrix change

import {
  sanitizeSecretValue,
  shortRev,
  type AttemptRevisionBinding,
} from './types.ts';

// ---------------------------------------------------------------------------
// OT-25.10: Explain conditional jobs skipped by event filters
// ---------------------------------------------------------------------------

export interface ConditionalJobInput {
  readonly jobKey: string;
  readonly jobName: string;
  readonly conclusion?: string | null;
  readonly ifExpr?: string | null;
  readonly needs?: readonly string[];
  readonly pathFilters?: readonly string[];
  readonly revision: string;
  readonly attempt: number;
}

export interface SkippedJobExplanation {
  readonly jobKey: string;
  readonly jobName: string;
  readonly category: 'event_filter' | 'branch_filter' | 'path_filter' | 'upstream_failed' | 'condition_expression' | 'unknown';
  readonly conditionExpr?: string;
  readonly reason: string;
  readonly binding: AttemptRevisionBinding;
}

function matchesSimpleGlob(file: string, pattern: string): boolean {
  const escaped = pattern
    .replace(/[.+^${}()|[\]\\]/g, '\\$&')
    .replace(/\*\*/g, '.*')
    .replace(/\*/g, '[^/]*');
  return new RegExp(`^${escaped}$`).test(file);
}

export function explainConditionalSkippedJobs(
  binding: AttemptRevisionBinding,
  runContext: {
    readonly eventName: string;
    readonly branch?: string | null;
    readonly changedPaths?: readonly string[];
  },
  jobs: readonly ConditionalJobInput[],
): readonly SkippedJobExplanation[] {
  const failedKeys = new Set(
    jobs
      .filter(
        (j) =>
          j.revision === binding.revision &&
          j.attempt === binding.attempt &&
          (j.conclusion === 'failure' || j.conclusion === 'timed_out' || j.conclusion === 'startup_failure'),
      )
      .map((j) => j.jobKey),
  );

  const out: SkippedJobExplanation[] = [];
  for (const j of jobs) {
    if (j.revision !== binding.revision || j.attempt !== binding.attempt) continue;
    if (j.conclusion !== 'skipped') continue;

    const expr = j.ifExpr?.trim() || undefined;
    const failedDep = (j.needs ?? []).find((d) => failedKeys.has(d));
    const paths = j.pathFilters ?? [];
    const changed = runContext.changedPaths ?? [];
    const pathMissed =
      paths.length > 0 &&
      changed.length > 0 &&
      !changed.some((f) => paths.some((p) => matchesSimpleGlob(f, p)));

    let category: SkippedJobExplanation['category'];
    let reason: string;

    if (expr && expr.includes('github.event_name')) {
      category = 'event_filter';
      reason = `Event filter \`${expr}\` did not match run event “${runContext.eventName}” (attempt ${binding.attempt} @ ${shortRev(binding.revision)}).`;
    } else if (expr && (expr.includes('github.ref') || expr.includes('github.base_ref'))) {
      category = 'branch_filter';
      reason = `Branch filter \`${expr}\` did not match branch “${runContext.branch ?? 'unknown'}” (attempt ${binding.attempt} @ ${shortRev(binding.revision)}).`;
    } else if (pathMissed) {
      category = 'path_filter';
      reason = `Path filter (${paths.join(', ')}) did not match any changed file in revision ${shortRev(binding.revision)}.`;
    } else if (failedDep) {
      category = 'upstream_failed';
      reason = `Skipped because required upstream job “${failedDep}” failed in attempt ${binding.attempt}.`;
    } else if (expr) {
      category = 'condition_expression';
      reason = `Job condition \`${expr}\` evaluated to false on event “${runContext.eventName}”.`;
    } else {
      category = 'unknown';
      reason = `Skip cause unavailable for trigger “${runContext.eventName}” on branch “${runContext.branch ?? 'unknown'}” (workflow condition or filter metadata not available).`;
    }

    out.push({
      jobKey: j.jobKey,
      jobName: j.jobName,
      category,
      conditionExpr: expr,
      reason,
      binding,
    });
  }
  return out;
}

// ---------------------------------------------------------------------------
// OT-25.11: Highlight changes to pipeline definitions since the last green build
// ---------------------------------------------------------------------------

export type PipelineChangeCategory = 'runner' | 'matrix' | 'condition' | 'env' | 'step' | 'config';

export interface PipelineChangeHighlight {
  readonly line: number;
  readonly kind: 'added' | 'removed';
  readonly category: PipelineChangeCategory;
  readonly text: string;
}

export interface PipelineDefinitionDiff {
  readonly binding: AttemptRevisionBinding;
  readonly lastGreenRevision: string;
  readonly filePath: string;
  readonly changed: boolean;
  readonly addedLines: number;
  readonly removedLines: number;
  readonly highlights: readonly PipelineChangeHighlight[];
}

function classifyPipelineLine(line: string): PipelineChangeCategory {
  const low = line.toLowerCase();
  if (low.includes('runs-on') || low.includes('agent') || low.includes('image:')) return 'runner';
  if (low.includes('matrix:') || low.includes('max-parallel') || low.includes('strategy:')) return 'matrix';
  if (low.includes('if:') || low.includes('when ') || low.includes('on:')) return 'condition';
  if (low.includes('env:') || low.includes('environment')) return 'env';
  if (low.includes('uses:') || low.includes('run:') || low.includes('sh ')) return 'step';
  return 'config';
}

export function diffPipelineDefinitionsSinceGreen(
  binding: AttemptRevisionBinding,
  lastGreenRevision: string,
  filePath: string,
  lastGreenText: string,
  currentText: string,
): PipelineDefinitionDiff {
  const oldLines = lastGreenText.split('\n');
  const newLines = currentText.split('\n');
  const maxLen = Math.max(oldLines.length, newLines.length);
  let addedLines = 0;
  let removedLines = 0;
  const highlights: PipelineChangeHighlight[] = [];

  for (let i = 0; i < maxLen; i++) {
    const o = oldLines[i];
    const n = newLines[i];
    if (o !== n) {
      if (o !== undefined && o.trim() !== '') {
        removedLines++;
        highlights.push({
          line: i + 1,
          kind: 'removed',
          category: classifyPipelineLine(o),
          text: sanitizeSecretValue('pipeline_line', o.trim()).value,
        });
      }
      if (n !== undefined && n.trim() !== '') {
        addedLines++;
        highlights.push({
          line: i + 1,
          kind: 'added',
          category: classifyPipelineLine(n),
          text: sanitizeSecretValue('pipeline_line', n.trim()).value,
        });
      }
    }
  }

  return {
    binding,
    lastGreenRevision,
    filePath,
    changed: addedLines > 0 || removedLines > 0,
    addedLines,
    removedLines,
    highlights,
  };
}

// ---------------------------------------------------------------------------
// OT-25.12: Compare sanitized parameters between manual and triggered builds
// ---------------------------------------------------------------------------

export interface SanitizedParamDiffRow {
  readonly name: string;
  readonly manualValue: string | null;
  readonly triggeredValue: string | null;
  readonly status: 'unchanged' | 'changed' | 'changed_redacted' | 'manual_only' | 'triggered_only';
  readonly redacted: boolean;
}

export type TriggerClassification = 'manual' | 'triggered' | 'unknown';

export interface ClassifiedBuildTrigger {
  readonly kind: TriggerClassification;
  readonly label: string;
}

const AUTOMATED_TRIGGER_RE =
  /\b(?:started by timer|timer|cron|schedule|scm change|push event|github push|gitlab push|bitbucket|webhook|branch indexing|upstream project|pull request|merge request|remote host|triggered by|auto(?:mated)?)\b/i;
const MANUAL_TRIGGER_RE = /\b(?:started by user|rebuilt|replayed|manual(?:ly)?)\b/i;

/** Classify a Jenkins build's trigger from its `causes` and/or `started_by` metadata (OT-25.12).
 *  Never treats two different usernames as evidence that one build was automated. */
export function classifyJenkinsBuildTrigger(
  causes?: readonly string[],
  startedBy?: string | null,
): ClassifiedBuildTrigger {
  const joinedCauses = (causes ?? []).map((c) => c.trim()).filter(Boolean);
  const by = startedBy?.trim() ?? '';
  for (const c of joinedCauses) {
    if (AUTOMATED_TRIGGER_RE.test(c)) {
      return { kind: 'triggered', label: c };
    }
  }
  if (by && AUTOMATED_TRIGGER_RE.test(by)) {
    return { kind: 'triggered', label: by };
  }
  for (const c of joinedCauses) {
    if (MANUAL_TRIGGER_RE.test(c)) {
      return { kind: 'manual', label: c };
    }
  }
  if (by && MANUAL_TRIGGER_RE.test(by)) {
    return { kind: 'manual', label: by };
  }
  // Jenkins `facts.rs` stores `userName`/`userId` into `started_by` for user-started builds
  // and `shortDescription` (e.g. "Started by timer") for non-user causes.
  if (by && joinedCauses.length === 0) {
    return { kind: 'manual', label: `Manual (${by})` };
  }
  return { kind: 'unknown', label: joinedCauses[0] || by || 'Unknown trigger' };
}

export interface JenkinsComparableBuildCandidate {
  readonly number: number;
  readonly started_by?: string | null;
  readonly causes?: readonly string[];
  readonly commit?: string | null;
  readonly parameters?: readonly { readonly name: string; readonly value?: unknown; readonly secret?: boolean }[];
}

/** Auto-select a comparable Jenkins build with the OPPOSITE trigger kind (manual vs automated)
 *  unless an explicit build ID was chosen (OT-25.12). Never treats a different username as automated. */
export function selectJenkinsComparableBuild<T extends JenkinsComparableBuildCandidate>(
  current: { readonly number: number; readonly causes?: readonly string[]; readonly started_by?: string | null },
  candidates: readonly T[],
  explicitBuildNo?: string,
): T | null {
  if (explicitBuildNo) {
    return candidates.find((r) => String(r.number) === explicitBuildNo) ?? null;
  }
  const curTrigger = classifyJenkinsBuildTrigger(current.causes, current.started_by);
  const eligible = candidates.filter((r) => r.number !== current.number && (r.parameters?.length ?? 0) > 0);
  if (curTrigger.kind === 'manual') {
    return eligible.find((r) => classifyJenkinsBuildTrigger(r.causes, r.started_by).kind === 'triggered') ?? null;
  }
  if (curTrigger.kind === 'triggered') {
    return eligible.find((r) => classifyJenkinsBuildTrigger(r.causes, r.started_by).kind === 'manual') ?? null;
  }
  return null;
}

export interface SanitizedParamComparison {
  readonly manualBinding: AttemptRevisionBinding;
  readonly triggeredBinding: AttemptRevisionBinding;
  readonly rows: readonly SanitizedParamDiffRow[];
  readonly changedCount: number;
  readonly redactedCount: number;
  readonly leftLabel?: string;
  readonly rightLabel?: string;
  readonly pairKind?: 'manual_vs_triggered' | 'same_trigger_pair';
}

export function compareSanitizedBuildParameters(
  manualBinding: AttemptRevisionBinding,
  manualParams: Readonly<Record<string, string>>,
  triggeredBinding: AttemptRevisionBinding,
  triggeredParams: Readonly<Record<string, string>>,
  labels?: {
    readonly leftLabel?: string;
    readonly rightLabel?: string;
    readonly pairKind?: 'manual_vs_triggered' | 'same_trigger_pair';
  },
): SanitizedParamComparison {
  const keys = [...new Set([...Object.keys(manualParams), ...Object.keys(triggeredParams)])].sort();
  let changedCount = 0;
  let redactedCount = 0;
  const rows: SanitizedParamDiffRow[] = [];

  for (const name of keys) {
    const hasManual = Object.prototype.hasOwnProperty.call(manualParams, name);
    const hasTriggered = Object.prototype.hasOwnProperty.call(triggeredParams, name);
    const rawM = hasManual ? manualParams[name] : null;
    const rawT = hasTriggered ? triggeredParams[name] : null;
    const sanM = rawM !== null ? sanitizeSecretValue(name, rawM) : null;
    const sanT = rawT !== null ? sanitizeSecretValue(name, rawT) : null;
    const redacted = Boolean(sanM?.redacted || sanT?.redacted);
    if (redacted) redactedCount++;

    let status: SanitizedParamDiffRow['status'] = 'unchanged';
    if (rawM !== null && rawT === null) {
      status = 'manual_only';
      changedCount++;
    } else if (rawM === null && rawT !== null) {
      status = 'triggered_only';
      changedCount++;
    } else if (rawM !== rawT) {
      status = redacted ? 'changed_redacted' : 'changed';
      changedCount++;
    }

    rows.push({
      name,
      manualValue: sanM ? sanM.value : null,
      triggeredValue: sanT ? sanT.value : null,
      status,
      redacted,
    });
  }

  return {
    manualBinding,
    triggeredBinding,
    rows,
    changedCount,
    redactedCount,
    leftLabel: labels?.leftLabel ?? 'Manual',
    rightLabel: labels?.rightLabel ?? 'Triggered',
    pairKind: labels?.pairKind ?? 'manual_vs_triggered',
  };
}

/** Build a trigger-aware Jenkins parameter comparison placing the manual build on the
 *  manual side and the automated/triggered build on the triggered side regardless of
 *  which build is currently open, and accurately labeling same-trigger pairs (OT-25.12). */
export function buildJenkinsParamComparison(opts: {
  readonly currentBinding: AttemptRevisionBinding;
  readonly currentNumber: number;
  readonly currentCauses?: readonly string[];
  readonly currentStartedBy?: string | null;
  readonly currentParams: Readonly<Record<string, string>>;
  readonly otherBinding: AttemptRevisionBinding;
  readonly otherNumber: number;
  readonly otherCauses?: readonly string[];
  readonly otherStartedBy?: string | null;
  readonly otherParams: Readonly<Record<string, string>>;
}): SanitizedParamComparison {
  const cur = classifyJenkinsBuildTrigger(opts.currentCauses, opts.currentStartedBy);
  const oth = classifyJenkinsBuildTrigger(opts.otherCauses, opts.otherStartedBy);

  if (cur.kind === 'manual' && oth.kind === 'triggered') {
    return compareSanitizedBuildParameters(
      opts.currentBinding,
      opts.currentParams,
      opts.otherBinding,
      opts.otherParams,
      {
        leftLabel: `#${opts.currentNumber} (Manual)`,
        rightLabel: `#${opts.otherNumber} (${oth.label})`,
        pairKind: 'manual_vs_triggered',
      },
    );
  }
  if (cur.kind === 'triggered' && oth.kind === 'manual') {
    return compareSanitizedBuildParameters(
      opts.otherBinding,
      opts.otherParams,
      opts.currentBinding,
      opts.currentParams,
      {
        leftLabel: `#${opts.otherNumber} (Manual)`,
        rightLabel: `#${opts.currentNumber} (${cur.label})`,
        pairKind: 'manual_vs_triggered',
      },
    );
  }
  // Same-trigger or unknown pair (e.g. comparing two manual builds explicitly picked by the user).
  return compareSanitizedBuildParameters(
    opts.currentBinding,
    opts.currentParams,
    opts.otherBinding,
    opts.otherParams,
    {
      leftLabel: `#${opts.currentNumber} (${cur.label})`,
      rightLabel: `#${opts.otherNumber} (${oth.label})`,
      pairKind: 'same_trigger_pair',
    },
  );
}

// ---------------------------------------------------------------------------
// OT-25.13: Show inherited workflow inputs from reusable definitions
// ---------------------------------------------------------------------------

export interface ReusableInputDef {
  readonly name: string;
  readonly defaultValue?: string;
  readonly required?: boolean;
  readonly type?: string;
}

export interface ReusableWorkflowCall {
  readonly callerJob: string;
  readonly reusableWorkflow: string;
  readonly withInputs: Readonly<Record<string, string>>;
  readonly secretsInherit?: boolean;
  readonly reusableDefs: readonly ReusableInputDef[];
}

export interface InheritedWorkflowInput {
  readonly callerJob: string;
  readonly reusableWorkflow: string;
  readonly name: string;
  readonly effectiveValue: string | null;
  readonly source: 'caller_override' | 'reusable_default' | 'missing_required' | 'unset_optional';
  readonly required: boolean;
  readonly redacted: boolean;
}

export interface InheritedWorkflowInputsReport {
  readonly binding: AttemptRevisionBinding;
  readonly inputs: readonly InheritedWorkflowInput[];
  readonly secretsInherited: boolean;
}

export function resolveInheritedReusableInputs(
  binding: AttemptRevisionBinding,
  calls: readonly ReusableWorkflowCall[],
): InheritedWorkflowInputsReport {
  const inputs: InheritedWorkflowInput[] = [];
  let secretsInherited = false;

  for (const call of calls) {
    if (call.secretsInherit) secretsInherited = true;
    const seen = new Set<string>();

    for (const def of call.reusableDefs) {
      seen.add(def.name);
      const hasOverride = Object.prototype.hasOwnProperty.call(call.withInputs, def.name);
      let rawVal: string | null = null;
      let source: InheritedWorkflowInput['source'];

      if (hasOverride) {
        rawVal = call.withInputs[def.name];
        source = 'caller_override';
      } else if (def.defaultValue !== undefined) {
        rawVal = def.defaultValue;
        source = 'reusable_default';
      } else if (def.required) {
        source = 'missing_required';
      } else {
        source = 'unset_optional';
      }

      const san = rawVal !== null ? sanitizeSecretValue(def.name, rawVal) : null;
      inputs.push({
        callerJob: call.callerJob,
        reusableWorkflow: call.reusableWorkflow,
        name: def.name,
        effectiveValue: san ? san.value : null,
        source,
        required: def.required === true,
        redacted: san?.redacted === true,
      });
    }

    for (const [name, value] of Object.entries(call.withInputs)) {
      if (seen.has(name)) continue;
      const san = sanitizeSecretValue(name, value);
      inputs.push({
        callerJob: call.callerJob,
        reusableWorkflow: call.reusableWorkflow,
        name,
        effectiveValue: san.value,
        source: 'caller_override',
        required: false,
        redacted: san.redacted,
      });
    }
  }

  return { binding, inputs, secretsInherited };
}

// ---------------------------------------------------------------------------
// OT-25.14: Estimate concurrency consumed by a proposed matrix change
// ---------------------------------------------------------------------------

export interface MatrixSpec {
  readonly axes: Readonly<Record<string, readonly string[]>>;
  readonly includeCount?: number;
  readonly excludeCount?: number;
  readonly maxParallel?: number | null;
}

export interface MatrixConcurrencyEstimate {
  readonly binding: AttemptRevisionBinding;
  readonly currentCombinations: number;
  readonly proposedCombinations: number;
  readonly currentPeakSlots: number;
  readonly proposedPeakSlots: number;
  readonly deltaSlots: number;
  readonly estimatedRunnerMinutesDelta: number;
  readonly exceedsPoolCapacity: boolean;
}

export function matrixTotalCombinations(spec: MatrixSpec): number {
  const axisLists = Object.values(spec.axes);
  const product =
    axisLists.length === 0
      ? 0
      : axisLists.reduce((acc, vals) => acc * Math.max(1, vals.length), 1);
  return Math.max(0, product - (spec.excludeCount ?? 0)) + (spec.includeCount ?? 0);
}

export function estimateMatrixConcurrencyChange(
  binding: AttemptRevisionBinding,
  current: MatrixSpec,
  proposed: MatrixSpec,
  observedVariantDurationMs: number,
  runnerPoolCapacity?: number,
): MatrixConcurrencyEstimate {
  const currentCombinations = matrixTotalCombinations(current);
  const proposedCombinations = matrixTotalCombinations(proposed);
  const currentPeakSlots =
    current.maxParallel != null ? Math.min(currentCombinations, current.maxParallel) : currentCombinations;
  const proposedPeakSlots =
    proposed.maxParallel != null ? Math.min(proposedCombinations, proposed.maxParallel) : proposedCombinations;
  const deltaSlots = proposedPeakSlots - currentPeakSlots;
  const comboDelta = proposedCombinations - currentCombinations;
  const estimatedRunnerMinutesDelta = Math.round(
    (comboDelta * Math.max(0, observedVariantDurationMs)) / 60_000,
  );
  const exceedsPoolCapacity =
    runnerPoolCapacity !== undefined && proposedPeakSlots > runnerPoolCapacity;

  return {
    binding,
    currentCombinations,
    proposedCombinations,
    currentPeakSlots,
    proposedPeakSlots,
    deltaSlots,
    estimatedRunnerMinutesDelta,
    exceedsPoolCapacity,
  };
}

/** Derive a live current MatrixSpec and median observed variant duration (ms) from
 *  a workflow's matrix jobs when YAML matrix metadata isn't separately supplied (OT-25.14). */
export function deriveCurrentMatrixSpecFromJobs(
  jobs: readonly { readonly name: string; readonly node?: string | null; readonly duration_ms?: number | null }[],
  matrixNodeKeys: ReadonlySet<string>,
): { spec: MatrixSpec; observedVariantDurationMs: number } | null {
  const matrixJobs = jobs.filter((j) => (j.node && matrixNodeKeys.has(j.node)) || /\([^)]+\)$/.test(j.name));
  if (matrixJobs.length === 0) return null;
  const tuples: string[][] = [];
  const durations: number[] = [];
  for (const j of matrixJobs) {
    if (typeof j.duration_ms === 'number' && j.duration_ms > 0) durations.push(j.duration_ms);
    const open = j.name.lastIndexOf('(');
    const close = j.name.lastIndexOf(')');
    if (open >= 0 && close > open + 1) {
      tuples.push(
        j.name
          .slice(open + 1, close)
          .split(',')
          .map((s) => s.trim())
          .filter(Boolean),
      );
    }
  }
  if (tuples.length === 0) return null;
  const width = Math.max(...tuples.map((t) => t.length));
  const axes: Record<string, string[]> = {};
  for (let i = 0; i < width; i++) {
    const vals = [...new Set(tuples.map((t) => t[i]).filter((v): v is string => !!v))];
    if (vals.length > 0) axes[`axis_${i + 1}`] = vals;
  }
  const sortedDur = [...durations].sort((a, b) => a - b);
  const medianDur = sortedDur.length > 0 ? sortedDur[Math.floor(sortedDur.length / 2)] : 60_000;
  return {
    spec: { axes },
    observedVariantDurationMs: medianDur,
  };
}
