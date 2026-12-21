// Evidence-backed CI failure investigation & approval-gated isolated
// reproduction / unpublished draft fix (OT-25.26).
//
// Pure domain module (no Svelte runes, no DOM, no stores) shared by both
// GitHub Actions (`github/GhaDiagnoseAside.svelte`) and Jenkins
// (`jenkins/JenkinsDiagnoseAside.svelte`), unit-tested in
// `ui/unit/ciInvestigation.test.ts`.

import type { GhaDiagnoseContext } from '../../lib/api/types/ci-analysis';
import type {
  BeforeAfterVerification,
  CiEvidenceAnnotation,
  CiEvidencePacket,
  CiInvestigationState,
  DiagnoseWorkflowInput,
  IsolatedWorktreeProof,
  JenkinsDiagnoseContextExt,
  SessionCommandExecutionRecord,
  VerificationExecutionProof,
} from './investigationTypes';
import type { TurnItem } from '../../lib/api/types';
import type { DiagnoseFile } from '../../lib/jenkins/replayModel';
import { buildIsolatedReproPrompt, shortRevision } from './investigationPrompts.ts';

export type {
  GhaDiagnoseAnnotation,
  InvestigationGuard,
  GhaDiagnoseContext,
} from '../../lib/api/types/ci-analysis';

export type * from './investigationTypes';
export * from './investigationPrompts.ts';

const FULL_SHA_RE = /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/i;
const SECRET_KEY_RE = /(?:token|secret|password|passwd|api[_-]?key|private[_-]?key|credential|auth|cookie|bearer)/i;
const SECRET_VALUE_RE = /\b(?:gh[pousr]_[A-Za-z0-9_]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9_-]{20,}|AKIA[0-9A-Z]{16}|Bearer\s+\S+)\b/gi;

export function isFullRevision(raw?: string | null): boolean {
  return !!raw && FULL_SHA_RE.test(raw.trim());
}

/** Deterministic fallback digest when an older daemon response omits `packet_digest`. */
export function fallbackPacketDigest(parts: readonly string[]): string {
  let h1 = 0x811c9dc5;
  let h2 = 0x01000193;
  for (const part of parts) {
    const tagged = `${part.length}:${part}\0`;
    for (let i = 0; i < tagged.length; i++) {
      const c = tagged.charCodeAt(i);
      h1 ^= c;
      h1 = Math.imul(h1, 0x01000193) >>> 0;
      h2 ^= (c + i) & 0xff;
      h2 = Math.imul(h2, 0x85ebca6b) >>> 0;
    }
  }
  return `${h1.toString(16).padStart(8, '0')}${h2.toString(16).padStart(8, '0')}`;
}

/** Scrub secret-looking workflow input keys and inline tokens before display or prompt assembly. */
export function redactWorkflowInputs(
  inputs: Record<string, unknown> | readonly { name: string; value: string }[],
): { items: readonly DiagnoseWorkflowInput[]; redactedCount: number } {
  let count = 0;
  const entries: [string, string][] = Array.isArray(inputs)
    ? inputs.map((item) => [String(item.name), String(item.value ?? '')])
    : Object.entries(inputs).map(([k, v]) => [k, v === null || v === undefined ? '' : typeof v === 'string' ? v : JSON.stringify(v)]);

  const out: DiagnoseWorkflowInput[] = entries.map(([rawKey, rawVal]) => {
    const name = rawKey.trim();
    if (SECRET_KEY_RE.test(name) && rawVal.length > 0 && rawVal !== '(set, not shown)' && rawVal !== '[redacted]') {
      count++;
      return Object.freeze({ name, value: '[redacted]' });
    }
    let val = rawVal;
    const matches = val.match(SECRET_VALUE_RE);
    if (matches) {
      count += matches.length;
      val = val.replace(SECRET_VALUE_RE, '[redacted]');
    }
    return Object.freeze({ name, value: val });
  });
  return { items: Object.freeze(out), redactedCount: count };
}

function normalizeAnnotationLevel(raw: string): 'failure' | 'warning' | 'notice' {
  const lower = raw.toLowerCase();
  if (lower === 'failure' || lower === 'error') return 'failure';
  if (lower === 'warning' || lower === 'warn') return 'warning';
  return 'notice';
}

function cleanBranch(branch?: string): string | undefined {
  const b = branch?.replace(/^refs\/(?:remotes\/origin|heads)\//, '').trim();
  return b || undefined;
}

/** Build an immutable CI evidence packet from `GET /gha/connections/{id}/diagnose`. */
export function packetFromGha(
  ctx: GhaDiagnoseContext,
  connectionName: string,
  extra?: {
    localWorkflow?: DiagnoseFile | null;
    workflowInputs?: Record<string, unknown> | readonly { name: string; value: string }[];
  },
): Readonly<CiEvidencePacket> {
  const rev = ctx.head_sha?.trim() || null;
  const scrubbedInputs = extra?.workflowInputs
    ? redactWorkflowInputs(extra.workflowInputs)
    : { items: Object.freeze([] as DiagnoseWorkflowInput[]), redactedCount: 0 };

  const workflowExcerpt = ctx.workflow_excerpt ?? extra?.localWorkflow?.text;
  const annotations = Object.freeze(
    ctx.annotations.map((a) =>
      Object.freeze({
        level: normalizeAnnotationLevel(a.level),
        path: a.path || undefined,
        startLine: a.start_line > 0 ? a.start_line : undefined,
        endLine: a.end_line > 0 ? a.end_line : undefined,
        title: a.title || undefined,
        message: a.message,
        rawDetails: a.raw_details || undefined,
      }),
    ),
  );

  const packetDigest =
    ctx.packet_digest?.trim() ||
    fallbackPacketDigest([
      'github_actions',
      ctx.repo,
      String(ctx.run_id),
      String(ctx.run_attempt),
      String(ctx.job_id),
      rev ?? '',
      ctx.workflow_path,
      ctx.failed_step ?? '',
      ctx.log,
    ]);

  return Object.freeze({
    provider: 'github_actions',
    packetDigest,
    sourceLabel: `GitHub Actions · ${connectionName}`,
    repoOrJob: ctx.repo,
    runId: String(ctx.run_id),
    runNumber: ctx.run_number,
    runAttempt: ctx.run_attempt,
    jobId: String(ctx.job_id),
    jobName: ctx.job_name,
    workflowName: ctx.workflow_name,
    workflowPath: ctx.workflow_path || extra?.localWorkflow?.path || undefined,
    event: ctx.event || undefined,
    displayTitle: ctx.display_title || undefined,
    result: ctx.job_conclusion ?? ctx.job_status,
    revision: rev,
    revisionVerified: isFullRevision(rev),
    branch: cleanBranch(ctx.head_branch),
    remotes: Object.freeze([ctx.remote || `https://github.com/${ctx.repo}`]),
    steps: Object.freeze([...ctx.steps]),
    failedStep: ctx.failed_step || undefined,
    failedCommand: ctx.failed_command || undefined,
    logSource: ctx.log_source,
    redactedLogExcerpt: ctx.log,
    logLinesDropped: ctx.log_lines_dropped,
    annotations,
    failedTests: Object.freeze([]),
    workflowInputs: scrubbedInputs.items,
    workflowExcerpt,
    workflowFileIncluded: !!workflowExcerpt,
    workflowTruncated: !!ctx.workflow_truncated,
    redactedCount: ctx.redacted + scrubbedInputs.redactedCount,
    url: ctx.job_html_url || undefined,
  });
}

/** Build an immutable CI evidence packet from `GET /jenkins/controllers/{id}/diagnose`. */
export function packetFromJenkins(
  ctx: JenkinsDiagnoseContextExt,
  controllerName: string,
  localFile?: DiagnoseFile | null,
): Readonly<CiEvidencePacket> {
  const rev = ctx.revision?.trim() || null;
  const scrubbedInputs = redactWorkflowInputs(ctx.parameters);
  const annotations: CiEvidenceAnnotation[] = (ctx.annotations ?? []).map((line) =>
    Object.freeze({
      level: 'failure' as const,
      message: line,
    }),
  );
  const packetDigest =
    ctx.packet_digest?.trim() ||
    fallbackPacketDigest([
      'jenkins',
      ctx.job,
      String(ctx.number),
      rev ?? '',
      ctx.failing_stage ?? '',
      ctx.log,
    ]);

  return Object.freeze({
    provider: 'jenkins',
    packetDigest,
    sourceLabel: `Jenkins · ${controllerName}`,
    repoOrJob: ctx.job,
    runId: String(ctx.number),
    runNumber: ctx.number,
    jobId: ctx.failing_stage ? `${ctx.job}#${ctx.number}:${ctx.failing_stage}` : `${ctx.job}#${ctx.number}`,
    jobName: ctx.failing_stage ? `${ctx.job} / ${ctx.failing_stage}` : ctx.job,
    workflowPath: localFile?.path ?? ctx.workflow_path ?? undefined,
    result: ctx.result ?? 'running',
    revision: rev,
    revisionVerified: isFullRevision(rev),
    branch: cleanBranch(ctx.branch),
    remotes: Object.freeze([...ctx.remotes]),
    steps: Object.freeze([...ctx.stages]),
    failedStep: ctx.failing_stage || undefined,
    failedCommand: ctx.failed_command || undefined,
    logSource: ctx.log_source,
    redactedLogExcerpt: ctx.log,
    logLinesDropped: ctx.log_lines_dropped,
    annotations: Object.freeze(annotations),
    failedTests: Object.freeze([...ctx.tests]),
    workflowInputs: scrubbedInputs.items,
    workflowExcerpt: localFile?.text,
    workflowFileIncluded: !!localFile?.text,
    workflowTruncated: false,
    redactedCount: ctx.redacted + scrubbedInputs.redactedCount,
  });
}

/** Create the initial read-only investigation state pinned to `packet`. */
export function createInvestigationState(packet: Readonly<CiEvidencePacket>): CiInvestigationState {
  return Object.freeze({
    packet,
    stage: 'read_only',
    sessionId: null,
    prPolicy: 'unpublished_draft_only',
    prPublished: false,
  });
}

export function markInvestigationStarted(
  state: CiInvestigationState,
  sessionId: string,
): CiInvestigationState {
  return Object.freeze({
    ...state,
    sessionId,
  });
}

export function canApproveIsolatedRepro(
  state: CiInvestigationState,
  hasLocalRepo: boolean,
): { allowed: boolean; reason?: string } {
  if (!state.sessionId) {
    return { allowed: false, reason: 'Start the read-only investigation first.' };
  }
  if (state.stage !== 'read_only') {
    return { allowed: false, reason: 'Isolated reproduction is already approved.' };
  }
  if (!state.packet.revision) {
    return {
      allowed: false,
      reason: 'This CI failure did not report an exact commit SHA to reproduce.',
    };
  }
  if (!hasLocalRepo) {
    return {
      allowed: false,
      reason: 'Register a local clone of this repository in Git before reproducing in isolation.',
    };
  }
  return { allowed: true };
}

export function approvalConfirmationCopy(
  packet: Readonly<CiEvidencePacket>,
  repoName: string,
  reproCommand?: string,
): { title: string; message: string; confirmLabel: string } {
  const sha = shortRevision(packet.revision);
  const cmd = reproCommand?.trim() || packet.failedCommand?.trim();
  const cmdPart = cmd ? ` and run \`${cmd}\`` : ' and run the failing test command';
  return {
    title: 'Approve isolated reproduction & draft fix?',
    message: `Otto will ask the agent to create an isolated detached worktree of ${repoName} at exact commit ${sha} (your main checkout stays untouched)${cmdPart} before and after applying a minimal draft fix. No push, PR publication, or CI trigger is allowed — the draft stays local and unpublished.`,
    confirmLabel: 'Approve isolated repro',
  };
}

function normalizeFsPath(p: string): string {
  return p.replace(/\\/g, '/').replace(/\/+$/, '');
}

/** Verify that a created/probed git worktree is isolated from `mainCheckoutPath`
 *  and pinned to `expectedRevision` (OT-25.26). */
export function verifyWorktreeIsolation(
  worktree: {
    readonly path: string;
    readonly head: string;
    readonly branch?: string | null;
    readonly is_main?: boolean;
  },
  opts: {
    readonly repoName: string;
    readonly mainCheckoutPath: string;
    readonly expectedRevision: string;
  },
): IsolatedWorktreeProof {
  const wtPath = normalizeFsPath(worktree.path);
  const mainPath = normalizeFsPath(opts.mainCheckoutPath);
  const head = worktree.head.trim().toLowerCase();
  const want = opts.expectedRevision.trim().toLowerCase();
  const revisionMatches = !!head && !!want && (head === want || head.startsWith(want) || want.startsWith(head));
  const distinctPath = !!wtPath && wtPath !== mainPath && worktree.is_main !== true;
  return Object.freeze({
    kind: 'detached_worktree',
    revision: opts.expectedRevision,
    repoName: opts.repoName,
    worktreePath: worktree.path,
    headSha: worktree.head,
    mainCheckoutPath: opts.mainCheckoutPath,
    mainCheckoutUntouched: true,
    verified: distinctPath && revisionMatches,
  });
}

/** Transition from read-only investigation to approval-gated isolated reproduction. */
export function approveIsolatedRepro(
  state: CiInvestigationState,
  opts: {
    repoName: string;
    reproCommand?: string;
    approvedAt?: number;
    isolation?: IsolatedWorktreeProof;
  },
): CiInvestigationState {
  if (!state.sessionId) {
    throw new Error('Cannot approve isolated reproduction before the read-only investigation has started.');
  }
  if (state.stage !== 'read_only') {
    throw new Error(`Cannot approve isolated reproduction from stage "${state.stage}".`);
  }
  if (!state.packet.revision) {
    throw new Error('Cannot approve isolated reproduction without an exact revision SHA.');
  }
  const isolation: IsolatedWorktreeProof = opts.isolation
    ? Object.freeze({ ...opts.isolation, mainCheckoutUntouched: true })
    : Object.freeze({
        kind: 'detached_worktree',
        revision: state.packet.revision,
        repoName: opts.repoName,
        mainCheckoutUntouched: true,
        verified: false,
      });
  return Object.freeze({
    ...state,
    stage: 'repro_approved',
    prPolicy: 'unpublished_draft_only',
    prPublished: false,
    reproApprovedAt: opts.approvedAt ?? Date.now(),
    reproCommand: opts.reproCommand?.trim() || state.packet.failedCommand,
    isolation,
  });
}

/** Atomically provision/verify an isolated worktree and deliver the Stage 2
 *  reproduction prompt. Only advances `state` to `repro_approved` AFTER both
 *  isolation verification and prompt delivery succeed — any rejection leaves
 *  `state` unchanged in `read_only` so the approval button stays retryable (OT-25.26). */
export async function executeIsolatedReproApproval(
  state: CiInvestigationState,
  opts: {
    readonly repoName: string;
    readonly mainCheckoutPath: string;
    readonly reproCommand?: string;
    readonly provisionWorktree: (revision: string) => Promise<{
      path: string;
      head: string;
      branch?: string | null;
      is_main?: boolean;
    }>;
    readonly sendPrompt: (prompt: string) => Promise<void>;
    readonly approvedAt?: number;
  },
): Promise<{ ok: true; state: CiInvestigationState } | { ok: false; state: CiInvestigationState; error: unknown }> {
  const rev = state.packet.revision;
  if (!rev) {
    return {
      ok: false,
      state,
      error: new Error('Cannot approve isolated reproduction without an exact revision SHA.'),
    };
  }
  try {
    const wt = await opts.provisionWorktree(rev);
    const proof = verifyWorktreeIsolation(wt, {
      repoName: opts.repoName,
      mainCheckoutPath: opts.mainCheckoutPath,
      expectedRevision: rev,
    });
    if (!proof.verified) {
      throw new Error(
        `Isolated checkout verification failed: worktree at "${wt.path}" (HEAD ${shortRevision(wt.head)}) is not an isolated checkout of ${shortRevision(rev)}.`,
      );
    }
    const followUp = buildIsolatedReproPrompt(state.packet, {
      repoName: opts.repoName,
      reproCommand: opts.reproCommand,
      worktreePath: proof.worktreePath,
    });
    // Advance ONLY after delivery succeeds so a failed send remains retryable.
    await opts.sendPrompt(followUp);
    const next = approveIsolatedRepro(state, {
      repoName: opts.repoName,
      reproCommand: opts.reproCommand,
      approvedAt: opts.approvedAt,
      isolation: proof,
    });
    return { ok: true, state: next };
  } catch (error) {
    return { ok: false, state, error };
  }
}

const NON_TEST_INSPECT_CMD_RE = /^\s*(?:cd\s+[^&;]+\s*&&\s*)?(?:git\s+(?:status|rev-parse|diff|log|branch|worktree|show)|pwd|ls|cat|head|tail|echo|printf)\b/i;

function revisionMatches(a?: string | null, b?: string | null): boolean {
  const x = a?.trim().toLowerCase() ?? '';
  const y = b?.trim().toLowerCase() ?? '';
  return !!x && !!y && (x === y || x.startsWith(y) || y.startsWith(x));
}

function isInsideApprovedWorktree(
  record: SessionCommandExecutionRecord,
  approvedWorktreePath: string,
  mainCheckoutPath?: string,
): boolean {
  const wt = normalizeFsPath(approvedWorktreePath);
  const main = mainCheckoutPath ? normalizeFsPath(mainCheckoutPath) : '';
  if (!wt) return false;

  if (record.cwd) {
    const cwd = normalizeFsPath(record.cwd);
    if (main && (cwd === main || cwd.startsWith(`${main}/`)) && !(wt.startsWith(`${main}/`) && (cwd === wt || cwd.startsWith(`${wt}/`)))) {
      return false;
    }
    return cwd === wt || cwd.startsWith(`${wt}/`);
  }

  // Fallback when provider omits `cwd`: require the command itself to explicitly
  // execute inside the approved worktree path (e.g. `cd <wt> && ...` or `git -C <wt>`).
  const cmdNorm = record.command.replace(/\\/g, '/');
  if (main && !wt.startsWith(`${main}/`) && cmdNorm.includes(main)) {
    return false;
  }
  return cmdNorm.includes(wt);
}

/** Extract settled `command_execution` turn items observed in the active runtime
 *  session at or after `sinceMs` (OT-25.26). */
export function extractSessionCommandExecutions(
  items: readonly TurnItem[],
  outputById?: Readonly<Record<string, string>>,
  sinceMs?: number,
): readonly SessionCommandExecutionRecord[] {
  const out: SessionCommandExecutionRecord[] = [];
  for (const item of items) {
    if (item.type !== 'command_execution') continue;
    if (item.status !== 'completed' && item.status !== 'failed') continue;
    if (item.exit_code === undefined || item.exit_code === null) continue;
    if (sinceMs !== undefined) {
      const ts = item.started_at ? Date.parse(item.started_at) : item.completed_at ? Date.parse(item.completed_at) : NaN;
      if (Number.isFinite(ts) && ts + 1000 < sinceMs) continue;
    }
    out.push(
      Object.freeze({
        id: item.id,
        ordinal: item.ordinal,
        command: item.input,
        exitCode: item.exit_code,
        status: item.status,
        output: outputById?.[item.id] ?? item.output ?? '',
        startedAt: item.started_at,
        completedAt: item.completed_at,
      }),
    );
  }
  return Object.freeze(out);
}

/** Record parsed before/after verification results while enforcing:
 *  1. Stage 1 read-only investigations can never become `draft_verified`.
 *  2. Verified isolated checkout at the pinned revision + ACTUAL session command
 *     execution records for BOTH the failing Before run and the later passing
 *     After run inside the approved worktree are strictly required (OT-25.26).
 *     Missing execution records are ALWAYS treated as unverified and keep the
 *     investigation open.
 *  3. PR publication remains strictly disabled (`prPublished: false`). */
export function recordVerification(
  state: CiInvestigationState,
  verification: BeforeAfterVerification,
  opts?: VerificationExecutionProof,
): CiInvestigationState {
  if (state.stage === 'read_only') {
    return state;
  }
  const reasons: string[] = [];
  const approvedWt = state.isolation?.worktreePath?.trim() ?? '';
  if (!state.isolation?.verified || !approvedWt) {
    reasons.push('isolated worktree checkout at pinned revision is not verified');
  }
  if (!state.packet.revision || !revisionMatches(state.isolation?.headSha, state.packet.revision)) {
    reasons.push('approved worktree HEAD does not match pinned revision');
  }
  if (opts?.observedWorktreeHead && !revisionMatches(opts.observedWorktreeHead, state.packet.revision)) {
    reasons.push(`worktree HEAD ${shortRevision(opts.observedWorktreeHead)} drifted from pinned ${shortRevision(state.packet.revision)}`);
  }
  if (verification.before.status !== 'failed' || verification.before.exitCode === undefined || verification.before.exitCode === 0) {
    reasons.push('Before test lacks executed non-zero exit code');
  }
  if (verification.after.status !== 'passed' || verification.after.exitCode !== 0) {
    reasons.push('After test lacks executed exit code 0');
  }
  if (verification.observedRevision && !revisionMatches(verification.observedRevision, state.packet.revision)) {
    reasons.push(`revision mismatch (${shortRevision(verification.observedRevision)} != ${shortRevision(state.packet.revision)})`);
  }
  if (
    verification.observedPacketDigest &&
    !state.packet.packetDigest.toLowerCase().startsWith(verification.observedPacketDigest.toLowerCase())
  ) {
    reasons.push('evidence packet digest mismatch');
  }
  if (
    verification.worktreePath &&
    approvedWt &&
    normalizeFsPath(verification.worktreePath) !== normalizeFsPath(approvedWt)
  ) {
    reasons.push('reported worktree path does not match approved isolated worktree');
  }
  if (
    verification.worktreePath &&
    state.isolation?.mainCheckoutPath &&
    normalizeFsPath(verification.worktreePath) === normalizeFsPath(state.isolation.mainCheckoutPath)
  ) {
    reasons.push('commands ran in primary checkout rather than isolated worktree');
  }

  // Require actual command execution records for BOTH Before (failing) and After (passing)
  // test runs inside the approved isolated worktree at the pinned revision.
  const executions = opts?.executions ?? [];
  let matchedBefore: SessionCommandExecutionRecord | undefined;
  let matchedAfter: SessionCommandExecutionRecord | undefined;
  if (executions.length === 0) {
    reasons.push('missing actual command execution records for Before/After test runs in the approved checkout');
  } else if (approvedWt) {
    const ordered = executions
      .map((rec, idx) => ({ rec, idx }))
      .sort((a, b) => (a.rec.ordinal ?? a.idx) - (b.rec.ordinal ?? b.idx));

    const inApprovedCheckout = ordered.filter(({ rec }) => {
      if (rec.exitCode === undefined) return false;
      if (NON_TEST_INSPECT_CMD_RE.test(rec.command)) return false;
      if (rec.revision && !revisionMatches(rec.revision, state.packet.revision)) return false;
      return isInsideApprovedWorktree(rec, approvedWt, state.isolation?.mainCheckoutPath);
    });

    const beforeEntry = inApprovedCheckout.find(({ rec }) => {
      if (rec.exitCode === undefined || rec.exitCode === 0) return false;
      return verification.before.exitCode === undefined || rec.exitCode === verification.before.exitCode;
    });
    if (!beforeEntry) {
      reasons.push('no failing Before test execution recorded in the approved isolated checkout at the pinned revision');
    } else {
      matchedBefore = beforeEntry.rec;
      const beforeOrder = beforeEntry.rec.ordinal ?? beforeEntry.idx;
      const afterEntry = inApprovedCheckout.find(({ rec, idx }) => {
        const order = rec.ordinal ?? idx;
        return order > beforeOrder && rec.exitCode === 0;
      });
      if (!afterEntry) {
        reasons.push('no subsequent passing After test execution (exit 0) recorded in the approved isolated checkout');
      } else {
        matchedAfter = afterEntry.rec;
      }
    }
  }

  const executionVerified = verification.executionVerified && reasons.length === 0;
  const unverifiedReason = executionVerified ? undefined : reasons.join('; ') || verification.unverifiedReason;
  return Object.freeze({
    ...state,
    stage: executionVerified ? 'draft_verified' : state.stage,
    prPolicy: 'unpublished_draft_only',
    prPublished: false,
    verification: Object.freeze({
      ...verification,
      executionVerified,
      beforeExecutionId: matchedBefore?.id,
      afterExecutionId: matchedAfter?.id,
      unverifiedReason,
      prPublished: false,
    }),
  });
}
