// Causal failure isolation across dependent jobs, matrix variants, and
// Jenkins stage trees (OT-25.01) + shared failure signature normalization.
// Pure domain module (no Svelte runes, no DOM, no stores).

import type {
  FailureRole,
  FailureCategory,
  MatrixVariantRef,
  ActionableFailureGroup,
  CascadeItem,
  FailureIsolation,
} from '../../../lib/api/types/ci-analysis';
import type {
  GhaGraph,
  GhaJob,
  JenkinsStage,
  JenkinsTestSummary,
} from '../../../lib/api/types';

export type {
  FailureRole,
  FailureCategory,
  MatrixVariantRef,
  ActionableFailureGroup,
  CascadeItem,
  FailureIsolation,
};

// ---------------------------------------------------------------------------
// Shared failure signature normalization
// ---------------------------------------------------------------------------

const ANSI_RE = /\u001b\[[0-9;?]*[ -/]*[@-~]/g;
const ISO_TS_RE = /^\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}/;
const CLOCK_RE = /^\d{2}:\d{2}:\d{2}/;
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const HEX_WITH_DIGIT_RE = /^(?=.*\d)[0-9a-f]{7,64}$/i;
const DURATION_RE = /^\d+(?:\.\d+)?(?:ms|s|m)$/i;
const DIGITS_RE = /^\d+$/;
const LINE_LOC_RE = /^([^:\s]+):(\d+(?::\d+)*)$/;

export function stripAnsi(raw: string): string {
  return raw.replace(ANSI_RE, '');
}

function normalizeToken(word: string): string {
  const trimmed = word.replace(/^[,;()[\]]+|[,;()[\]]+$/g, '');
  if (!trimmed) return '';
  if (ISO_TS_RE.test(trimmed) || CLOCK_RE.test(trimmed)) return '';
  if (UUID_RE.test(trimmed)) return '<uuid>';
  if (HEX_WITH_DIGIT_RE.test(trimmed)) return '<hex>';
  if (
    trimmed.startsWith('/tmp/') ||
    trimmed.startsWith('/var/folders/') ||
    trimmed.startsWith('/home/runner/work/') ||
    trimmed.startsWith('/Users/runner/work/')
  ) {
    return '<tmp_path>';
  }
  if (DURATION_RE.test(trimmed)) return '<dur>';
  if (DIGITS_RE.test(trimmed)) return '<num>';
  const loc = LINE_LOC_RE.exec(trimmed);
  if (loc) return `${loc[1].toLowerCase()}:<line>`;
  return trimmed.toLowerCase();
}

export function normalizeErrorFingerprint(raw: string): string {
  const clean = stripAnsi(raw);
  const tokens: string[] = [];
  for (const line of clean.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    for (const word of trimmed.split(/\s+/)) {
      const norm = normalizeToken(word);
      if (norm) tokens.push(norm);
      if (tokens.length >= 24) break;
    }
    if (tokens.length > 0) break;
  }
  return tokens.join(' ').slice(0, 160);
}

export function normalizeFailureSignature(stepOrStage?: string | null, error?: string | null): string {
  const step = stepOrStage ? stripAnsi(stepOrStage).trim().replace(/\s+/g, ' ').toLowerCase() : '';
  const err = error ? normalizeErrorFingerprint(error) : '';
  if (step && err) return `${step} :: ${err}`;
  if (step) return step;
  if (err) return err;
  return 'unknown_failure';
}

function shortHash(parts: readonly string[]): string {
  let h1 = 0x811c9dc5;
  let h2 = 0x01000193;
  for (const p of parts) {
    for (let i = 0; i < p.length; i++) {
      const c = p.charCodeAt(i);
      h1 ^= c;
      h1 = Math.imul(h1, 0x01000193) >>> 0;
      h2 ^= c ^ (i & 0xff);
      h2 = Math.imul(h2, 0x85ebca6b) >>> 0;
    }
    h1 ^= 0x1f;
    h1 = Math.imul(h1, 0x01000193) >>> 0;
  }
  return (h1.toString(16).padStart(8, '0') + h2.toString(16).padStart(8, '0')).slice(0, 12);
}

// ---------------------------------------------------------------------------
// OT-25.01: Causal Failure Isolation
// ---------------------------------------------------------------------------

export interface DagNodeInput {
  key: string;
  name: string;
  needs: string[];
  matrix: boolean;
}

export interface DagJobInput {
  id: string;
  node_key: string;
  name: string;
  status: string;
  conclusion?: string;
  failed_step?: string;
  error_excerpt?: string;
  started_at_ms?: number;
  completed_at_ms?: number;
  matrix_axes?: string[];
}

const FAIL_CONCLUSIONS = new Set(['failure', 'failed', 'timed_out', 'startup_failure', 'unstable']);
const CANCEL_CONCLUSIONS = new Set(['cancelled', 'canceled', 'aborted']);
const SKIP_CONCLUSIONS = new Set(['skipped', 'not_built', 'not_executed']);

export function isFailureConclusion(c?: string | null): boolean {
  return !!c && FAIL_CONCLUSIONS.has(c.toLowerCase());
}
function isCanceledConclusion(c?: string | null): boolean {
  return !!c && CANCEL_CONCLUSIONS.has(c.toLowerCase());
}
function isSkippedConclusion(c?: string | null): boolean {
  return !!c && SKIP_CONCLUSIONS.has(c.toLowerCase());
}

const SETUP_HINTS = [
  'setup', 'set up', 'bootstrap', 'prepare', 'checkout', 'install deps',
  'install dependencies', 'restore cache', 'toolchain', 'provision', 'init',
  'env setup', 'configure',
];
const TEST_HINTS = [
  'test', 'spec', 'jest', 'vitest', 'pytest', 'junit', 'cargo test',
  'go test', 'assert', 'e2e', 'integration', 'unit',
];
const INFRA_HINTS = [
  'runner', 'timed_out', 'timeout', 'connection refused', '502', '503',
  'rate limit', 'no space left', 'oom',
];
const BUILD_HINTS = [
  'build', 'compile', 'typecheck', 'tsc', 'lint', 'clippy', 'webpack', 'vite', 'package',
];

export function inferFailureCategory(nodeName: string, failedStep: string | undefined, signature: string): FailureCategory {
  const stepLow = (failedStep ?? '').toLowerCase();
  const nodeLow = nodeName.toLowerCase();
  if (SETUP_HINTS.some((h) => stepLow.includes(h) || nodeLow.includes(h))) return 'shared_setup';
  const hay = `${nodeLow} ${stepLow} ${signature.toLowerCase()}`;
  if (TEST_HINTS.some((h) => hay.includes(h))) return 'test_failure';
  if (INFRA_HINTS.some((h) => hay.includes(h))) return 'infrastructure';
  if (BUILD_HINTS.some((h) => hay.includes(h))) return 'build_failure';
  return 'unknown';
}

export function parseMatrixAxes(nodeName: string, jobName: string, explicit?: readonly string[]): string[] {
  if (explicit && explicit.length > 0) return [...explicit];
  if (jobName.startsWith(nodeName)) {
    const rest = jobName.slice(nodeName.length).trim();
    if (rest.startsWith('(') && rest.endsWith(')')) {
      return rest.slice(1, -1).split(',').map((s) => s.trim()).filter(Boolean);
    }
    if (rest.startsWith('/')) {
      return rest.slice(1).split('/').map((s) => s.trim()).filter(Boolean);
    }
  }
  const open = jobName.lastIndexOf('(');
  const close = jobName.lastIndexOf(')');
  if (open >= 0 && close > open + 1) {
    return jobName.slice(open + 1, close).split(',').map((s) => s.trim()).filter(Boolean);
  }
  return [];
}

function computeCommonAxes(allAxes: readonly string[][]): string[] {
  if (allAxes.length < 2) return [];
  const first = allAxes[0] ?? [];
  const out: string[] = [];
  for (const axis of first) {
    if (allAxes.slice(1).every((arr) => arr.includes(axis)) && !out.includes(axis)) {
      out.push(axis);
    }
  }
  return out;
}

export function isolateDagFailures(nodes: readonly DagNodeInput[], jobs: readonly DagJobInput[]): FailureIsolation {
  const nodeMap = new Map(nodes.map((n) => [n.key, n]));
  const jobsByNode = new Map<string, DagJobInput[]>();
  for (const j of jobs) {
    const list = jobsByNode.get(j.node_key) ?? [];
    list.push(j);
    jobsByNode.set(j.node_key, list);
  }

  const failedNodes = new Set(
    nodes
      .filter((n) => (jobsByNode.get(n.key) ?? []).some((j) => isFailureConclusion(j.conclusion)))
      .map((n) => n.key),
  );

  const failedAncestors = new Map<string, string[]>();
  for (const n of nodes) {
    const seen = new Set<string>();
    const queue: string[] = [];
    for (const dep of n.needs) {
      if (!seen.has(dep)) {
        seen.add(dep);
        queue.push(dep);
      }
    }
    const hit = new Set<string>();
    while (queue.length > 0) {
      const cur = queue.shift()!;
      if (failedNodes.has(cur)) hit.add(cur);
      const def = nodeMap.get(cur);
      if (def) {
        for (const parent of def.needs) {
          if (!seen.has(parent)) {
            seen.add(parent);
            queue.push(parent);
          }
        }
      }
    }
    if (hit.size > 0) failedAncestors.set(n.key, [...hit].sort());
  }

  const rootFailedNodes = new Set([...failedNodes].filter((k) => !failedAncestors.has(k)));
  for (const [k, list] of failedAncestors) {
    const roots = list.filter((c) => rootFailedNodes.has(c));
    if (roots.length > 0) failedAncestors.set(k, roots);
  }

  const rootFailedSigs = new Map<string, Set<string>>();
  for (const rk of rootFailedNodes) {
    const nodeName = nodeMap.get(rk)?.name ?? rk;
    const sigs = new Set<string>();
    for (const j of (jobsByNode.get(rk) ?? []).filter((x) => isFailureConclusion(x.conclusion))) {
      sigs.add(normalizeFailureSignature(j.failed_step ?? nodeName, j.error_excerpt));
    }
    rootFailedSigs.set(rk, sigs);
  }

  const UPSTREAM_TIE_HINTS = [
    'upstream',
    'missing artifact',
    'artifact not found',
    'unable to find artifact',
    'dependency failed',
    'needs.',
    'prior stage failed',
    'skipped due to',
  ];

  function isEvidenceTiedToUpstream(n: DagNodeInput, j: DagJobInput, causes: readonly string[]): boolean {
    const excerpt = j.error_excerpt?.trim() || '';
    const step = j.failed_step?.trim() || '';
    if (!excerpt && !step) return true;
    const sig = normalizeFailureSignature(step || n.name, excerpt || undefined);
    const hay = `${step.toLowerCase()} ${excerpt.toLowerCase()}`;
    if (UPSTREAM_TIE_HINTS.some((h) => hay.includes(h))) return true;
    for (const c of causes) {
      if (rootFailedSigs.get(c)?.has(sig)) return true;
      const cname = (nodeMap.get(c)?.name ?? c).toLowerCase();
      const ckey = c.toLowerCase();
      if (excerpt && ((cname.length >= 3 && hay.includes(cname)) || (ckey.length >= 3 && hay.includes(ckey)))) {
        return true;
      }
    }
    return false;
  }

  const cascades: CascadeItem[] = [];
  const cascadeByOrigin = new Map<string, Set<string>>();
  let cascadeSkipped = 0;
  let cascadeCanceled = 0;
  let cascadeFailed = 0;
  const independentDownstream = new Map<string, DagJobInput[]>();

  for (const n of nodes) {
    const causes = failedAncestors.get(n.key);
    if (!causes) continue;
    const nodeJobs = jobsByNode.get(n.key) ?? [];
    if (nodeJobs.length === 0) {
      cascadeSkipped++;
      for (const c of causes) {
        const set = cascadeByOrigin.get(c) ?? new Set<string>();
        set.add(n.key);
        cascadeByOrigin.set(c, set);
      }
      cascades.push({
        node_key: n.key,
        node_name: n.name,
        role: 'cascade_skipped',
        caused_by: causes,
        reason: `Skipped because upstream ${causes.join(', ')} failed`,
      });
      continue;
    }
    for (const j of nodeJobs) {
      if (isFailureConclusion(j.conclusion) && !isEvidenceTiedToUpstream(n, j, causes)) {
        const list = independentDownstream.get(n.key) ?? [];
        list.push(j);
        independentDownstream.set(n.key, list);
        continue;
      }
      let role: FailureRole | null = null;
      if (isFailureConclusion(j.conclusion)) {
        cascadeFailed++;
        role = 'cascade_failed';
      } else if (isCanceledConclusion(j.conclusion)) {
        cascadeCanceled++;
        role = 'cascade_canceled';
      } else if (isSkippedConclusion(j.conclusion) || !j.conclusion) {
        cascadeSkipped++;
        role = 'cascade_skipped';
      }
      if (!role) continue;
      for (const c of causes) {
        const set = cascadeByOrigin.get(c) ?? new Set<string>();
        set.add(n.key);
        cascadeByOrigin.set(c, set);
      }
      const verb = role === 'cascade_failed' ? 'Failed downstream after' : role === 'cascade_canceled' ? 'Canceled after' : 'Skipped because';
      cascades.push({
        node_key: n.key,
        node_name: j.name,
        job_id: j.id,
        role,
        caused_by: causes,
        reason: `${verb} upstream ${causes.join(', ')} failed`,
      });
    }
  }

  const candidates: { group: ActionableFailureGroup; earliestMs: number }[] = [];
  const downstreamIndependentCandidates: { group: ActionableFailureGroup; earliestMs: number }[] = [];
  for (const n of nodes) {
    const isRoot = rootFailedNodes.has(n.key);
    const indepJobs = independentDownstream.get(n.key);
    if (!isRoot && !indepJobs) continue;
    const nodeJobs = jobsByNode.get(n.key) ?? [];
    const totalVariants = Math.max(1, nodeJobs.length);
    const canceledJobs = isRoot ? nodeJobs.filter((j) => isCanceledConclusion(j.conclusion)) : [];
    for (const cj of canceledJobs) {
      cascadeCanceled++;
      cascades.push({
        node_key: n.key,
        node_name: cj.name,
        job_id: cj.id,
        role: 'cascade_canceled',
        caused_by: [n.key],
        reason: `Matrix sibling canceled by fail-fast in ${n.name}`,
      });
    }

    const bySig = new Map<string, DagJobInput[]>();
    const failingPool = isRoot ? nodeJobs.filter((x) => isFailureConclusion(x.conclusion)) : indepJobs!;
    for (const j of failingPool) {
      const sig = normalizeFailureSignature(j.failed_step ?? n.name, j.error_excerpt);
      const list = bySig.get(sig) ?? [];
      list.push(j);
      bySig.set(sig, list);
    }

    const blockedNodes = isRoot ? [...(cascadeByOrigin.get(n.key) ?? new Set<string>())].sort() : [];
    for (const [sig, members] of bySig) {
      members.sort(
        (a, b) =>
          (a.completed_at_ms ?? Number.MAX_SAFE_INTEGER) - (b.completed_at_ms ?? Number.MAX_SAFE_INTEGER) ||
          (a.started_at_ms ?? Number.MAX_SAFE_INTEGER) - (b.started_at_ms ?? Number.MAX_SAFE_INTEGER) ||
          a.id.localeCompare(b.id),
      );
      const rep = members[0];
      const earliestMs = rep.completed_at_ms ?? rep.started_at_ms ?? Number.MAX_SAFE_INTEGER;
      const axesAll: string[][] = [];
      const variants: MatrixVariantRef[] = members.map((m) => {
        const axes = parseMatrixAxes(n.name, m.name, m.matrix_axes);
        axesAll.push(axes);
        return {
          job_id: m.id,
          job_name: m.name,
          matrix_label: axes.length > 0 ? axes.join(', ') : m.name,
          conclusion: m.conclusion ?? 'failure',
          completed_at_ms: m.completed_at_ms,
        };
      });
      const commonAxes = computeCommonAxes(axesAll);
      const category = inferFailureCategory(n.name, rep.failed_step, sig);
      const variantCount = variants.length;
      const summaryParts: string[] = [
        variantCount > 1
          ? `${n.name}: ${variantCount} of ${totalVariants} matrix variants failed`
          : `${n.name} failed`,
      ];
      if (rep.failed_step && rep.failed_step.toLowerCase() !== n.name.toLowerCase()) {
        summaryParts.push(`in “${rep.failed_step}”`);
      }
      if (commonAxes.length > 0) summaryParts.push(`(shared: ${commonAxes.join(', ')})`);
      if (blockedNodes.length > 0) {
        summaryParts.push(`→ blocked ${blockedNodes.length} downstream ${blockedNodes.length === 1 ? 'job' : 'jobs'}`);
      }
      if (canceledJobs.length > 0) summaryParts.push(`(${canceledJobs.length} fail-fast canceled)`);

      const entry = {
        earliestMs,
        group: {
          group_id: shortHash([n.key, sig]),
          node_key: n.key,
          node_name: n.name,
          role: (isRoot ? 'origin' : 'independent') as FailureRole,
          category,
          signature: sig,
          failed_step: rep.failed_step,
          representative_job_id: rep.id,
          representative_job_name: rep.name,
          variants,
          variant_count: variantCount,
          total_matrix_variants: totalVariants,
          canceled_siblings: canceledJobs.length,
          cascade_downstream_count: blockedNodes.length,
          blocked_downstream_nodes: blockedNodes,
          common_axes: commonAxes,
          summary: summaryParts.join(' '),
        },
      };
      if (isRoot) candidates.push(entry);
      else downstreamIndependentCandidates.push(entry);
    }
  }

  candidates.sort((a, b) => {
    const ag = a.group;
    const bg = b.group;
    if (bg.cascade_downstream_count !== ag.cascade_downstream_count) {
      return bg.cascade_downstream_count - ag.cascade_downstream_count;
    }
    const aSetup = ag.category === 'shared_setup' ? 1 : 0;
    const bSetup = bg.category === 'shared_setup' ? 1 : 0;
    if (bSetup !== aSetup) return bSetup - aSetup;
    if (bg.variant_count !== ag.variant_count) return bg.variant_count - ag.variant_count;
    if (a.earliestMs !== b.earliestMs) return a.earliestMs - b.earliestMs;
    return ag.node_key.localeCompare(bg.node_key) || ag.group_id.localeCompare(bg.group_id);
  });

  const origins: ActionableFailureGroup[] = [];
  const independentFailures: ActionableFailureGroup[] = [];
  if (candidates.length > 0) {
    const primary = candidates[0].group;
    origins.push(primary);
    for (const c of candidates.slice(1)) {
      const sameSharedSetup =
        primary.category === 'shared_setup' &&
        c.group.category === 'shared_setup' &&
        c.group.signature === primary.signature;
      if (sameSharedSetup) origins.push({ ...c.group, role: 'origin' });
      else independentFailures.push({ ...c.group, role: 'independent' });
    }
  }

  downstreamIndependentCandidates.sort(
    (a, b) =>
      a.earliestMs - b.earliestMs ||
      a.group.node_key.localeCompare(b.group.node_key) ||
      a.group.group_id.localeCompare(b.group.group_id),
  );
  for (const c of downstreamIndependentCandidates) {
    independentFailures.push({ ...c.group, role: 'independent' });
  }

  const primary = origins[0];
  const totalCascade = cascadeSkipped + cascadeCanceled + cascadeFailed;
  let summary = 'No actionable failures detected.';
  if (primary) {
    summary = `First actionable failure: ${primary.summary}`;
    if (origins.length > 1) summary += ` (+${origins.length - 1} matching origin)`;
    if (independentFailures.length > 0) {
      summary += ` · ${independentFailures.length} independent ${independentFailures.length === 1 ? 'failure' : 'failures'} isolated separately`;
    }
    if (totalCascade > 0) {
      summary += ` · ${totalCascade} downstream cascade effects separated (${cascadeSkipped} skipped, ${cascadeCanceled} canceled)`;
    }
  }

  return {
    total_jobs: jobs.length,
    failed_jobs: jobs.filter((j) => isFailureConclusion(j.conclusion)).length,
    actionable_count: origins.length + independentFailures.length,
    origin_count: origins.length,
    independent_count: independentFailures.length,
    cascade_skipped_count: cascadeSkipped,
    cascade_canceled_count: cascadeCanceled,
    cascade_failed_count: cascadeFailed,
    primary_origin: primary,
    origins,
    independent_failures: independentFailures,
    cascades,
    summary,
  };
}

export function isolateGhaRunFailures(graph: GhaGraph, jobs: readonly GhaJob[]): FailureIsolation {
  const nodes: DagNodeInput[] = graph.nodes.map((n) => ({
    key: n.key,
    name: n.name,
    needs: [...n.needs],
    matrix: n.matrix,
  }));
  const nodeNameByKey = new Map(graph.nodes.map((n) => [n.key, n.name]));
  const dagJobs: DagJobInput[] = jobs.map((j) => {
    const nodeKey = j.node ?? String(j.id);
    const nodeName = nodeNameByKey.get(nodeKey) ?? j.name;
    const failedStep = j.steps.find((st) => isFailureConclusion(st.conclusion))?.name;
    const startedMs = j.started_at ? Date.parse(j.started_at) : undefined;
    const completedMs = j.completed_at ? Date.parse(j.completed_at) : undefined;
    return {
      id: String(j.id),
      node_key: nodeKey,
      name: j.name,
      status: j.status,
      conclusion: j.conclusion,
      failed_step: failedStep,
      started_at_ms: Number.isFinite(startedMs) ? startedMs : undefined,
      completed_at_ms: Number.isFinite(completedMs) ? completedMs : undefined,
      matrix_axes: parseMatrixAxes(nodeName, j.name),
    };
  });
  return isolateDagFailures(nodes, dagJobs);
}

export function jenkinsStageConclusion(status: string): string | undefined {
  switch (status.toLowerCase()) {
    case 'success': return 'success';
    case 'failed':
    case 'failure': return 'failure';
    case 'unstable': return 'unstable';
    case 'aborted':
    case 'cancelled':
    case 'canceled': return 'cancelled';
    case 'skipped':
    case 'not_built':
    case 'not_executed': return 'skipped';
    case 'running':
    case 'in_progress':
    case 'queued':
    case 'paused':
    case '': return undefined;
    default: return status.toLowerCase();
  }
}

function deepestFailingJenkinsStage(stage: JenkinsStage): JenkinsStage | undefined {
  for (const child of stage.children) {
    const found = deepestFailingJenkinsStage(child);
    if (found) return found;
  }
  return isFailureConclusion(jenkinsStageConclusion(stage.status)) ? stage : undefined;
}

export function isolateJenkinsStageFailures(
  stages: readonly JenkinsStage[],
  tests?: JenkinsTestSummary | null,
): FailureIsolation {
  const blockErrors = new Map<string, string>();
  if (tests) {
    for (const f of tests.failures) {
      const msg = `${f.class_name}.${f.name}${f.error ? `: ${f.error}` : ''}`;
      for (const b of f.enclosing_blocks ?? []) {
        if (!blockErrors.has(b)) blockErrors.set(b, msg);
      }
    }
  }
  const nodes: DagNodeInput[] = [];
  const jobs: DagJobInput[] = [];
  let prevTop: string | null = null;

  for (const st of stages) {
    const nodeKey = st.id || st.name;
    const isParallel = st.children.length > 0;
    nodes.push({
      key: nodeKey,
      name: st.name,
      needs: prevTop ? [prevTop] : [],
      matrix: isParallel,
    });
    if (isParallel) {
      for (const branch of st.children) {
        const leaf = deepestFailingJenkinsStage(branch) ?? branch;
        const conc = jenkinsStageConclusion(branch.status);
        jobs.push({
          id: branch.id || `${st.name}/${branch.name}`,
          node_key: nodeKey,
          name: `${st.name} (${branch.name})`,
          status: conc ? 'completed' : 'in_progress',
          conclusion: conc,
          failed_step: leaf.id !== branch.id ? leaf.name : branch.name,
          error_excerpt: blockErrors.get(leaf.id) ?? blockErrors.get(branch.id),
          started_at_ms: branch.start_ms > 0 ? branch.start_ms : undefined,
          completed_at_ms: branch.start_ms > 0 ? branch.start_ms + Math.max(0, branch.duration_ms) : undefined,
          matrix_axes: branch.name.split('/').map((s) => s.trim()).filter(Boolean),
        });
      }
    } else {
      const conc = jenkinsStageConclusion(st.status);
      jobs.push({
        id: nodeKey,
        node_key: nodeKey,
        name: st.name,
        status: conc ? 'completed' : 'in_progress',
        conclusion: conc,
        failed_step: isFailureConclusion(conc) ? st.name : undefined,
        error_excerpt: blockErrors.get(st.id),
        started_at_ms: st.start_ms > 0 ? st.start_ms : undefined,
        completed_at_ms: st.start_ms > 0 ? st.start_ms + Math.max(0, st.duration_ms) : undefined,
      });
    }
    prevTop = nodeKey;
  }
  return isolateDagFailures(nodes, jobs);
}
