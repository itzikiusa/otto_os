// Pass 5 Jenkins Recovery, Completion Provenance, Queue Cancellation &
// Shared-Library Replay Review:
// - OT-25.24: Detect a renamed Jenkins job when a saved build link stops resolving
// - OT-25.25: Show the controller that supplied each Jenkinsfile completion
// - OT-25.27: Cancel a queued Jenkins item by queue ID and handle the race when it has already started
// - OT-25.28: Include changed shared-library scripts in the Jenkins Replay review

import type { JenkinsQueueCancelOutcome as QueueCancelOutcome } from '../../../lib/api/types/ci-analysis';
import { plural } from '../../../lib/plural.ts';
import { normalizeRemote } from '../../../lib/jenkins/replayModel.ts';
import { shortRev, type AttemptRevisionBinding } from './types.ts';

// ---------------------------------------------------------------------------
// OT-25.24: Detect a renamed Jenkins job when a saved build link stops resolving
// ---------------------------------------------------------------------------

export interface JobRenameProbe {
  readonly fullName: string;
  readonly remotes: readonly string[];
  readonly recentRevisions: readonly string[];
  readonly lastBuildNumber?: number;
}

export interface RenamedJobCandidate {
  readonly fullName: string;
  readonly score: number;
  readonly confidence: 'high' | 'medium' | 'low';
  readonly reasons: readonly string[];
  readonly lastBuildNumber?: number;
  readonly matchedBuildNumber?: number;
  readonly matchedRevision?: string;
}

export interface RenamedOpenTarget {
  readonly primaryBuildNumber?: number;
  readonly primaryLabel: string;
  readonly primaryVerified: boolean;
  readonly latestBuildNumber?: number;
  readonly offerLatestSeparately: boolean;
}

/** Decide which build to reopen for a renamed-job candidate so a saved link to build #41
 *  is never silently replaced with a newer retry #42 (OT-25.24). */
export function resolveRenamedOpenTarget(
  candidate: {
    readonly full_name?: string;
    readonly fullName?: string;
    readonly matched_build_number?: number;
    readonly matchedBuildNumber?: number;
    readonly last_build_number?: number;
    readonly lastBuildNumber?: number;
  },
  savedBuildNumber?: number,
): RenamedOpenTarget {
  const matched = candidate.matched_build_number ?? candidate.matchedBuildNumber;
  const latest = candidate.last_build_number ?? candidate.lastBuildNumber;
  if (matched !== undefined) {
    return {
      primaryBuildNumber: matched,
      primaryLabel: `#${matched} (saved revision)`,
      primaryVerified: true,
      latestBuildNumber: latest,
      offerLatestSeparately: latest !== undefined && latest !== matched,
    };
  }
  if (savedBuildNumber !== undefined) {
    return {
      primaryBuildNumber: savedBuildNumber,
      primaryLabel: `saved #${savedBuildNumber} (unverified)`,
      primaryVerified: false,
      latestBuildNumber: latest,
      offerLatestSeparately: latest !== undefined && latest !== savedBuildNumber,
    };
  }
  return {
    primaryBuildNumber: latest,
    primaryLabel: latest !== undefined ? `#${latest}` : '',
    primaryVerified: false,
    latestBuildNumber: latest,
    offerLatestSeparately: false,
  };
}

export interface RenamedJobResolution {
  readonly originalJob: string;
  readonly expectedRevision?: string;
  readonly expectedRemote?: string;
  readonly bestMatch: RenamedJobCandidate | null;
  readonly candidates: readonly RenamedJobCandidate[];
}

function tokenizeJobLeaf(job: string): string[] {
  const leaf = job.split('/').pop() ?? job;
  return leaf
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter(Boolean);
}

function parentFolderOf(job: string): string {
  const idx = job.lastIndexOf('/');
  return idx === -1 ? '' : job.slice(0, idx);
}

export function detectRenamedJenkinsJob(
  originalJob: string,
  opts: { readonly expectedRemote?: string; readonly expectedRevision?: string },
  probes: readonly JobRenameProbe[],
): RenamedJobResolution {
  const wantRemote = opts.expectedRemote ? normalizeRemote(opts.expectedRemote) : '';
  const wantRev = opts.expectedRevision?.trim().toLowerCase() ?? '';
  const origParent = parentFolderOf(originalJob);
  const origTokens = tokenizeJobLeaf(originalJob);

  const candidates: RenamedJobCandidate[] = [];
  for (const p of probes) {
    if (p.fullName === originalJob) continue;
    let score = 0;
    const reasons: string[] = [];
    let matchedRevision: string | undefined;

    if (wantRev) {
      const hit = p.recentRevisions.find((r) => {
        const low = r.toLowerCase();
        return low === wantRev || low.startsWith(wantRev) || wantRev.startsWith(low);
      });
      if (hit) {
        score += 60;
        matchedRevision = hit;
        reasons.push(`Built exact revision ${shortRev(hit)}`);
      }
    }
    if (wantRemote && p.remotes.some((r) => normalizeRemote(r) === wantRemote)) {
      score += 45;
      reasons.push(`Checks out same git remote (${wantRemote})`);
    }
    if (origParent && parentFolderOf(p.fullName) === origParent) {
      score += 15;
      reasons.push(`Same folder (${origParent})`);
    }
    const candTokens = tokenizeJobLeaf(p.fullName);
    const shared = origTokens.filter((t) => candTokens.includes(t)).length;
    if (shared > 0 && origTokens.length > 0) {
      const sim = Math.floor((shared * 30) / Math.max(origTokens.length, candTokens.length));
      if (sim > 0) {
        score += sim;
        reasons.push(`Shares ${plural(shared, 'job name token')}`);
      }
    }

    if (score >= 30) {
      const confidence: RenamedJobCandidate['confidence'] =
        score >= 85 ? 'high' : score >= 50 ? 'medium' : 'low';
      candidates.push({
        fullName: p.fullName,
        score,
        confidence,
        reasons,
        lastBuildNumber: p.lastBuildNumber,
        matchedRevision,
      });
    }
  }

  candidates.sort((a, b) => b.score - a.score || a.fullName.localeCompare(b.fullName));
  const top = candidates.slice(0, 5);
  return {
    originalJob,
    expectedRevision: opts.expectedRevision,
    expectedRemote: opts.expectedRemote,
    bestMatch: top[0] && top[0].score >= 50 ? top[0] : null,
    candidates: top,
  };
}

// ---------------------------------------------------------------------------
// OT-25.25: Show the controller that supplied each Jenkinsfile completion
// ---------------------------------------------------------------------------

export interface JenkinsCompletionProvenance {
  readonly label: string;
  readonly kind: 'controller' | 'baseline' | 'library' | 'file' | 'syntax';
  readonly controllerName: string;
  readonly controllerUrl?: string;
  readonly jenkinsVersion?: string;
  readonly badge: string;
}

export function extractCompletionControllerProvenance(item: {
  readonly label: string;
  readonly detail?: string;
  readonly labelDetails?: { readonly description?: string };
  readonly data?: {
    readonly sourceController?: {
      readonly kind?: string;
      readonly name?: string;
      readonly url?: string;
      readonly jenkinsVersion?: string;
      readonly badge?: string;
    };
  };
}): JenkinsCompletionProvenance {
  const sc = item.data?.sourceController;
  if (sc?.name) {
    const kind =
      sc.kind === 'controller' ||
      sc.kind === 'baseline' ||
      sc.kind === 'library' ||
      sc.kind === 'file' ||
      sc.kind === 'syntax'
        ? sc.kind
        : 'controller';
    return {
      label: item.label,
      kind,
      controllerName: sc.name,
      controllerUrl: sc.url || undefined,
      jenkinsVersion: sc.jenkinsVersion || undefined,
      badge: sc.badge || item.labelDetails?.description || `controller: ${sc.name}`,
    };
  }
  const detail = item.detail ?? '';
  if (detail.includes('project library')) {
    return { label: item.label, kind: 'library', controllerName: 'project library', badge: 'project library' };
  }
  if (detail.includes('Declarative syntax')) {
    return { label: item.label, kind: 'syntax', controllerName: 'Declarative syntax', badge: 'Declarative syntax' };
  }
  const catMatch = /·\s*([^·]+?)\s+catalogue\b/.exec(detail);
  if (catMatch?.[1]) {
    const name = catMatch[1].trim();
    return { label: item.label, kind: 'controller', controllerName: name, badge: `controller: ${name}` };
  }
  return {
    label: item.label,
    kind: 'baseline',
    controllerName: 'bundled baseline',
    badge: item.labelDetails?.description ?? 'bundled baseline',
  };
}

// ---------------------------------------------------------------------------
// OT-25.27: Cancel a queued Jenkins item by queue ID + handle already-started race
// ---------------------------------------------------------------------------

export type { QueueCancelOutcome };

export function describeQueueCancelOutcome(outcome: QueueCancelOutcome): {
  readonly tone: 'ok' | 'warn' | 'neutral';
  readonly headline: string;
  readonly nextStep?: string;
} {
  switch (outcome.status) {
    case 'cancelled':
      return {
        tone: 'ok',
        headline: `Canceled queued item #${outcome.queue_id}${outcome.task ? ` (${outcome.task})` : ''}.`,
      };
    case 'already_started':
      return {
        tone: 'warn',
        headline: `Queue item #${outcome.queue_id} already started as ${outcome.task} #${outcome.build_number}.`,
        nextStep: outcome.abort_available ? `Open or abort build #${outcome.build_number}.` : undefined,
      };
    case 'already_cancelled':
      return {
        tone: 'neutral',
        headline: `Queue item #${outcome.queue_id} was already canceled.`,
      };
    case 'still_queued':
      return {
        tone: 'warn',
        headline: `Queue item #${outcome.queue_id}${outcome.task ? ` (${outcome.task})` : ''} still appears queued.`,
        nextStep: 'Cancellation is not confirmed yet — refresh queue status or retry.',
      };
    case 'pending_recheck':
      return {
        tone: 'warn',
        headline: `Queue item #${outcome.queue_id} cancellation could not be confirmed.`,
        nextStep: 'Recheck the queue and recent builds before assuming it stopped.',
      };
  }
}

// ---------------------------------------------------------------------------
// OT-25.28: Include changed shared-library scripts in the Jenkins Replay review
// ---------------------------------------------------------------------------

export interface SharedLibraryScriptReview {
  readonly name: string;
  readonly changed: boolean;
  readonly addedLines: number;
  readonly removedLines: number;
  readonly previewHunks: readonly string[];
  readonly hasDeployEffects: boolean;
  readonly deployEffects: readonly string[];
}

export interface ReplaySharedLibraryReviewReport {
  readonly binding: AttemptRevisionBinding;
  readonly totalLoaded: number;
  readonly changedCount: number;
  readonly scripts: readonly SharedLibraryScriptReview[];
}

const LIB_DEPLOY_RE = /\b(?:kubectl\s+apply|helm\s+(?:upgrade|install|push)|terraform\s+apply|docker\s+push|git\s+push|argocd\s+app\s+sync)\b/i;

export function buildReplaySharedLibraryReview(
  binding: AttemptRevisionBinding,
  baseLoaded: readonly (readonly [string, string])[],
  edited: readonly (readonly [string, string])[],
): ReplaySharedLibraryReviewReport {
  const editedMap = new Map(edited);
  const scripts: SharedLibraryScriptReview[] = [];
  let changedCount = 0;

  for (const [name, baseText] of baseLoaded) {
    const nextText = editedMap.get(name) ?? baseText;
    const changed = nextText !== baseText;
    if (changed) changedCount++;

    const baseLines = baseText.split('\n');
    const nextLines = nextText.split('\n');
    const maxLen = Math.max(baseLines.length, nextLines.length);
    let addedLines = 0;
    let removedLines = 0;
    const previewHunks: string[] = [];
    const deployEffects: string[] = [];

    if (changed) {
      for (let i = 0; i < maxLen; i++) {
        const b = baseLines[i];
        const n = nextLines[i];
        if (b !== n) {
          if (b !== undefined) {
            removedLines++;
            if (previewHunks.length < 24) previewHunks.push(`- L${i + 1}: ${b}`);
          }
          if (n !== undefined) {
            addedLines++;
            if (previewHunks.length < 24) previewHunks.push(`+ L${i + 1}: ${n}`);
          }
        }
      }
    }

    for (let i = 0; i < nextLines.length; i++) {
      if (LIB_DEPLOY_RE.test(nextLines[i])) {
        deployEffects.push(`L${i + 1}: ${nextLines[i].trim()}`);
      }
    }

    scripts.push({
      name,
      changed,
      addedLines,
      removedLines,
      previewHunks,
      hasDeployEffects: deployEffects.length > 0,
      deployEffects,
    });
  }

  return {
    binding,
    totalLoaded: baseLoaded.length,
    changedCount,
    scripts,
  };
}
