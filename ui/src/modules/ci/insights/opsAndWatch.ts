// Pass 5 CI Operations, Replay Safety, Expiry, PR Watch & Jenkins Recovery:
// - OT-25.15: Link a waiting job to the approval or resource it needs
// - OT-25.16: Warn before replaying a stage with deployment effects
// - OT-25.20: Offer artifact expiry reminders for unresolved investigations
// - OT-25.23: Let users watch just the checks blocking one PR
// - OT-25.24: Detect a renamed Jenkins job when a saved build link stops resolving
// - OT-25.25: Show the controller that supplied each Jenkinsfile completion
// - OT-25.27: Cancel a queued Jenkins item by queue ID and handle the race when it has already started
// - OT-25.28: Include changed shared-library scripts in the Jenkins Replay review

import type {
  GhaJob,
  GhaPendingDeployment,
  JenkinsDeployMarker,
  JenkinsQueueItem,
} from '../../../lib/api/types';
import { plural } from '../../../lib/plural.ts';
import { extractJenkinsQueueLabel } from './queueAndTiming.ts';
import { shortRev, type AttemptRevisionBinding } from './types.ts';

export * from './jenkinsOps.ts';

// ---------------------------------------------------------------------------
// OT-25.15: Link a waiting job to the approval or resource it needs
// ---------------------------------------------------------------------------

export interface WaitingJobBlockerLink {
  readonly jobId: string;
  readonly jobName: string;
  readonly blockerKind:
    | 'environment_approval'
    | 'jenkins_input'
    | 'runner_label_capacity'
    | 'concurrency_lock'
    | 'unconfirmed_wait';
  readonly resourceName: string;
  readonly environmentId?: number;
  readonly confirmed?: boolean;
  readonly actionLabel: string;
  readonly production: boolean;
  readonly binding: AttemptRevisionBinding;
}

const KNOWN_ENV_TOKENS = [
  'production',
  'prod',
  'staging',
  'stage',
  'canary',
  'qa',
  'uat',
  'preprod',
  'development',
  'dev',
] as const;

function jobNameContradictsEnv(jobName: string, pendingEnvName: string): boolean {
  const lowJob = jobName.toLowerCase();
  const lowPending = pendingEnvName.toLowerCase();
  if (lowPending && lowJob.includes(lowPending)) return false;
  for (const tok of KNOWN_ENV_TOKENS) {
    const re = new RegExp(`\\b${tok}\\b`, 'i');
    if (re.test(lowJob) && !re.test(lowPending)) {
      return true;
    }
  }
  return false;
}

export function linkWaitingJobsToBlockers(
  binding: AttemptRevisionBinding,
  opts: {
    readonly ghaJobs?: readonly GhaJob[];
    readonly ghaPending?: readonly GhaPendingDeployment[];
    readonly ghaJobEnvironments?: Readonly<Record<string, string>>;
    readonly jenkinsQueue?: readonly JenkinsQueueItem[];
    readonly jenkinsInputs?: readonly { id: string; message: string; stage?: string; production?: boolean }[];
  },
): readonly WaitingJobBlockerLink[] {
  const out: WaitingJobBlockerLink[] = [];
  const pending = opts.ghaPending ?? [];
  const jobEnvs = opts.ghaJobEnvironments ?? {};
  const matchedPendingIds = new Set<number>();

  const attemptGhaJobs = (opts.ghaJobs ?? []).filter((j) => j.run_attempt === binding.attempt);
  const waitingJobsCount = attemptGhaJobs.filter((j) => j.status === 'waiting').length;

  for (const inp of opts.jenkinsInputs ?? []) {
    out.push({
      jobId: `input:${inp.id}`,
      jobName: inp.stage ? `Stage “${inp.stage}”` : 'Paused input step',
      blockerKind: 'jenkins_input',
      resourceName: inp.stage ?? inp.id,
      confirmed: true,
      actionLabel: `Approve input: ${inp.message}`,
      production: inp.production === true,
      binding,
    });
  }

  for (const j of attemptGhaJobs) {
    if (j.status === 'waiting') {
      const envHint = (
        (j.node ? jobEnvs[j.node] : undefined) ??
        jobEnvs[j.name] ??
        jobEnvs[String(j.id)]
      )?.trim();
      let matched: GhaPendingDeployment | undefined;
      if (envHint) {
        // Explicit job environment declared: ONLY match that exact environment.
        // Never fall back to another pending environment on a mismatch (OT-25.15).
        matched = pending.find((p) => p.environment.name.toLowerCase() === envHint.toLowerCase());
      } else {
        matched =
          pending.find((p) => {
            const envLow = p.environment.name.toLowerCase();
            return !!envLow && j.name.toLowerCase().includes(envLow);
          }) ??
          (pending.length === 1 &&
          waitingJobsCount === 1 &&
          !jobNameContradictsEnv(j.name, pending[0].environment.name)
            ? pending[0]
            : undefined);
      }

      if (matched) {
        matchedPendingIds.add(matched.environment.id);
        out.push({
          jobId: String(j.id),
          jobName: j.name,
          blockerKind: 'environment_approval',
          resourceName: matched.environment.name,
          environmentId: matched.environment.id,
          confirmed: true,
          actionLabel: matched.current_user_can_approve
            ? `Review approval for ${matched.environment.name} (blocks ${j.name})`
            : `Awaiting authorized reviewer for ${matched.environment.name} (blocks ${j.name})`,
          production: matched.production,
          binding,
        });
      } else {
        const resource = envHint || j.labels[0] || 'unconfirmed';
        out.push({
          jobId: String(j.id),
          jobName: j.name,
          blockerKind: 'unconfirmed_wait',
          resourceName: resource,
          confirmed: false,
          actionLabel: envHint
            ? `Waiting on unconfirmed approval for environment “${envHint}” (not matched in pending deployments)`
            : `Waiting on unconfirmed approval or resource for ${j.name}`,
          production: false,
          binding,
        });
      }
    } else if (j.status === 'queued') {
      const label = j.labels[0] ?? 'default-runner';
      out.push({
        jobId: String(j.id),
        jobName: j.name,
        blockerKind: 'runner_label_capacity',
        resourceName: label,
        confirmed: true,
        actionLabel: `Waiting for runner label “${label}”`,
        production: false,
        binding,
      });
    }
  }

  // Unmatched pending deployments (e.g. before the waiting job object appears in jobs)
  // are placed at the front so pending approvals remain immediately actionable.
  const unmatchedPending: WaitingJobBlockerLink[] = [];
  for (const p of pending) {
    if (matchedPendingIds.has(p.environment.id)) continue;
    unmatchedPending.push({
      jobId: `env:${p.environment.id}`,
      jobName: `Deploy to ${p.environment.name}`,
      blockerKind: 'environment_approval',
      resourceName: p.environment.name,
      environmentId: p.environment.id,
      confirmed: true,
      actionLabel: p.current_user_can_approve
        ? `Review approval for ${p.environment.name}`
        : `Awaiting authorized reviewer for ${p.environment.name}`,
      production: p.production,
      binding,
    });
  }

  for (const q of opts.jenkinsQueue ?? []) {
    const label = extractJenkinsQueueLabel(q.why);
    out.push({
      jobId: `queue:${q.id}`,
      jobName: q.task,
      blockerKind: q.blocked ? 'concurrency_lock' : 'runner_label_capacity',
      resourceName: label,
      confirmed: true,
      actionLabel: q.why ?? `Waiting for executor on “${label}”`,
      production: false,
      binding,
    });
  }

  return [...unmatchedPending, ...out];
}

// ---------------------------------------------------------------------------
// OT-25.16: Warn before replaying a stage with deployment effects
// ---------------------------------------------------------------------------

export interface StageDeployWarning {
  readonly stage: string;
  readonly riskLevel: 'high' | 'medium' | 'low';
  readonly requiresAcknowledgement: boolean;
  readonly effects: readonly JenkinsDeployMarker[];
  readonly summary: string;
  readonly binding: AttemptRevisionBinding;
}

/** Evaluate deployment-effect warnings for every stage executed by Jenkins Replay (OT-25.16).
 *  Because Replay submits the full pipeline script, `targetStage` never filters out
 *  other stages that deploy, publish, or bind credentials. */
export function evaluateStageReplayDeployWarnings(
  binding: AttemptRevisionBinding,
  markers: readonly JenkinsDeployMarker[],
  opts: { readonly isProd: boolean; readonly targetStage?: string },
): readonly StageDeployWarning[] {
  const byStage = new Map<string, JenkinsDeployMarker[]>();
  for (const m of markers) {
    const stageName = m.stage?.trim() || 'Top-level / Pipeline';
    const arr = byStage.get(stageName) ?? [];
    arr.push(m);
    byStage.set(stageName, arr);
  }

  const targetHint = opts.targetStage?.trim();
  return [...byStage.entries()]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([stage, effects]) => {
      const hasDeployOrPublish = effects.some((e) => e.kind === 'deploy' || e.kind === 'publish');
      const hasCreds = effects.some((e) => e.kind === 'credentials');
      const riskLevel: StageDeployWarning['riskLevel'] =
        hasDeployOrPublish && opts.isProd ? 'high' : hasDeployOrPublish || hasCreds ? 'medium' : 'low';
      const requiresAcknowledgement = hasDeployOrPublish || (opts.isProd && hasCreds);
      const kinds = [...new Set(effects.map((e) => e.kind))].join(', ');
      const scopeNote =
        targetHint && targetHint.toLowerCase() !== stage.toLowerCase()
          ? ` (Replay executes the full script, not only “${targetHint}”)`
          : '';
      return {
        stage,
        riskLevel,
        requiresAcknowledgement,
        effects,
        summary: `Stage “${stage}” has ${plural(effects.length, 'external effect')} (${kinds})${scopeNote} on attempt ${binding.attempt} @ ${shortRev(binding.revision)} — confirm before replaying.`,
        binding,
      };
    });
}

// ---------------------------------------------------------------------------
// OT-25.20: Offer artifact expiry reminders for unresolved investigations
// ---------------------------------------------------------------------------

export interface InvestigationArtifactRef {
  readonly investigationId: string;
  readonly resolved: boolean;
  readonly artifactName: string;
  readonly expiresAtMs: number;
  readonly revision: string;
  readonly attempt: number;
}

export interface ArtifactExpiryReminder {
  readonly investigationId: string;
  readonly artifactName: string;
  readonly urgency: 'expired' | 'critical' | 'soon';
  readonly remainingHours: number;
  readonly revision: string;
  readonly attempt: number;
  readonly recommendedAction: string;
}

/** Join tracked investigations for a run with artifacts carrying `expires_at` timestamps,
 *  strictly matching the selected attempt and revision using artifact provenance so
 *  multi-attempt retries never cross-contaminate reminders (OT-25.20). */
export function buildInvestigationArtifactExpiryRefs(
  investigations: readonly {
    readonly investigationId: string;
    readonly resolved: boolean;
    readonly revision: string;
    readonly attempt: number;
  }[],
  artifacts: readonly {
    readonly id?: number | string;
    readonly name: string;
    readonly expires_at?: string;
    readonly created_at?: string;
    readonly expired?: boolean;
    readonly run_attempt?: number;
    readonly source_commit_sha?: string;
  }[],
  nowMs: number,
  opts?: {
    readonly binding?: AttemptRevisionBinding;
    readonly runAttempts?: number;
    readonly attemptWindow?: { readonly startMs?: number; readonly endMs?: number };
    readonly provenanceByArtifactId?: ReadonlyMap<
      string,
      { readonly run_attempt?: number; readonly source_commit_sha?: string }
    >;
  },
): InvestigationArtifactRef[] {
  const out: InvestigationArtifactRef[] = [];
  const binding = opts?.binding;
  const multiAttempt =
    (opts?.runAttempts ?? 1) > 1 ||
    (binding !== undefined && binding.attempt > 1) ||
    investigations.some((i) => i.attempt > 1) ||
    new Set(investigations.map((i) => i.attempt)).size > 1;

  for (const inv of investigations) {
    if (binding) {
      if (inv.attempt !== binding.attempt) continue;
      if (binding.revision && inv.revision && inv.revision !== binding.revision) continue;
    }
    for (const art of artifacts) {
      const parsed = art.expires_at ? Date.parse(art.expires_at) : NaN;
      const expiresAtMs = Number.isFinite(parsed) ? parsed : art.expired ? nowMs - 1 : NaN;
      if (!Number.isFinite(expiresAtMs)) continue;

      const prov = art.id !== undefined ? opts?.provenanceByArtifactId?.get(String(art.id)) : undefined;
      const artRev = art.source_commit_sha ?? prov?.source_commit_sha;
      if (artRev && inv.revision && artRev !== inv.revision) continue;

      let artAttempt: number | undefined = art.run_attempt ?? prov?.run_attempt;
      if (artAttempt === undefined && !multiAttempt) {
        artAttempt = inv.attempt;
      } else if (artAttempt === undefined && binding && opts?.attemptWindow) {
        const createdMs = art.created_at ? Date.parse(art.created_at) : NaN;
        const { startMs, endMs } = opts.attemptWindow;
        if (
          Number.isFinite(createdMs) &&
          startMs !== undefined &&
          createdMs >= startMs &&
          (endMs === undefined || createdMs <= endMs + 120_000)
        ) {
          artAttempt = binding.attempt;
        }
      }
      if (artAttempt === undefined || artAttempt !== inv.attempt) continue;

      out.push({
        investigationId: inv.investigationId,
        resolved: inv.resolved,
        artifactName: art.name,
        expiresAtMs,
        revision: inv.revision,
        attempt: inv.attempt,
      });
    }
  }
  return out;
}

export function computeArtifactExpiryReminders(
  items: readonly InvestigationArtifactRef[],
  nowMs: number,
): readonly ArtifactExpiryReminder[] {
  const out: ArtifactExpiryReminder[] = [];
  for (const item of items) {
    if (item.resolved) continue;
    const remMs = item.expiresAtMs - nowMs;
    const remainingHours = Math.floor(remMs / 3_600_000);
    let urgency: ArtifactExpiryReminder['urgency'];
    let recommendedAction: string;
    if (remMs <= 0) {
      urgency = 'expired';
      recommendedAction = 'Artifact expired; re-run or capture a local diagnostic copy.';
    } else if (remainingHours <= 24) {
      urgency = 'critical';
      recommendedAction = 'Download & pin artifact before it expires within 24 hours.';
    } else if (remainingHours <= 72) {
      urgency = 'soon';
      recommendedAction = 'Download artifact soon; expires within 72 hours.';
    } else {
      continue;
    }
    out.push({
      investigationId: item.investigationId,
      artifactName: item.artifactName,
      urgency,
      remainingHours,
      revision: item.revision,
      attempt: item.attempt,
      recommendedAction,
    });
  }
  return out.sort((a, b) => a.remainingHours - b.remainingHours);
}

// ---------------------------------------------------------------------------
// OT-25.23: Let users watch just the checks blocking one PR
// ---------------------------------------------------------------------------

export interface PrCheckCandidate {
  readonly checkName: string;
  readonly runId?: number | null;
  readonly checkRunId?: number | null;
  readonly attempt?: number | null;
  readonly revision: string;
  readonly status: string;
  readonly conclusion?: string | null;
}

export interface PrBlockingChecksWatch {
  readonly prNumber: number;
  readonly prHeadSha: string;
  readonly mergeState: 'blocked' | 'pending' | 'ready';
  readonly blockingChecks: readonly PrCheckCandidate[];
  readonly ignoredNonBlocking: number;
  readonly staleChecksExcluded: number;
}

export function filterPrBlockingChecks(
  prNumber: number,
  prHeadSha: string,
  requiredChecks: readonly string[],
  candidates: readonly PrCheckCandidate[],
): PrBlockingChecksWatch {
  const req = new Set(requiredChecks.map((s) => s.toLowerCase()));
  const latestByName = new Map<string, PrCheckCandidate>();
  let ignoredNonBlocking = 0;
  let staleChecksExcluded = 0;

  for (const c of candidates) {
    const key = c.checkName.toLowerCase();
    if (!req.has(key)) {
      ignoredNonBlocking++;
      continue;
    }
    if (c.revision !== prHeadSha) {
      staleChecksExcluded++;
      continue;
    }
    const prev = latestByName.get(key);
    if (!prev || (c.attempt ?? 0) >= (prev.attempt ?? 0)) {
      latestByName.set(key, c);
    }
  }

  const blockingChecks = [...latestByName.values()].sort((a, b) =>
    a.checkName.localeCompare(b.checkName),
  );
  const anyFailed = blockingChecks.some((c) =>
    c.conclusion === 'failure' ||
    c.conclusion === 'timed_out' ||
    c.conclusion === 'startup_failure' ||
    c.conclusion === 'cancelled',
  );
  const anyPending = blockingChecks.some((c) => c.status !== 'completed' || !c.conclusion);
  const mergeState: PrBlockingChecksWatch['mergeState'] = anyFailed
    ? 'blocked'
    : anyPending || blockingChecks.length < req.size
      ? 'pending'
      : 'ready';

  return {
    prNumber,
    prHeadSha,
    mergeState,
    blockingChecks,
    ignoredNonBlocking,
    staleChecksExcluded,
  };
}
