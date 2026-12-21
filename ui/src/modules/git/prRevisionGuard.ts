// Shared revision-pinning guard for Pull Request actions.
// Every PR inspection, draft, triage, or governance action captures the head
// (and optional base) SHA it was evaluated against. When a second head arrives
// during review, callers verify the pin so every action either retains its
// intended revision explicitly or requests reconfirmation before executing.
import { sameHead } from './pr-merge-gate.ts';

export interface RevisionPin {
  /** PR head SHA this analysis or action was prepared against. */
  expectedHeadSha: string;
  /** Optional target/base branch SHA at capture time. */
  expectedBaseSha?: string | null;
  /** Optional ISO timestamp when the pin was captured. */
  capturedAt?: string;
}

export type RevisionGuardStatus = 'matched' | 'reconfirm_required' | 'unknown_head';

export interface RevisionGuardVerdict {
  status: RevisionGuardStatus;
  /** True only when the live head matches the pinned head (action can run directly). */
  retainsIntendedRevision: boolean;
  /** True when a second head arrived and explicit reconfirmation is required. */
  needsReconfirmation: boolean;
  expectedHeadSha: string;
  liveHeadSha: string | null;
  baseMoved: boolean;
  headline: string;
  detail: string;
  confirmLabel: string;
}

function cleanSha(sha: string | null | undefined): string | null {
  if (typeof sha !== 'string') return null;
  const trimmed = sha.trim();
  return trimmed.length > 0 ? trimmed : null;
}

export function shortRevision(sha: string | null | undefined): string {
  const clean = cleanSha(sha);
  return clean ? clean.slice(0, 7) : 'unknown';
}

export function createRevisionPin(
  headSha: string | null | undefined,
  baseSha?: string | null,
  capturedAt?: string,
): RevisionPin {
  return {
    expectedHeadSha: cleanSha(headSha) ?? '',
    ...(baseSha !== undefined ? { expectedBaseSha: cleanSha(baseSha) } : {}),
    ...(capturedAt ? { capturedAt } : {}),
  };
}

/**
 * Compare a pinned PR revision against the live head (and optional live base)
 * to determine whether an action still targets its intended revision or must
 * request reconfirmation after a second head arrived during review.
 */
export function evaluateRevisionPin(
  pin: RevisionPin,
  liveHeadSha: string | null | undefined,
  liveBaseSha?: string | null,
  actionName = 'this action',
): RevisionGuardVerdict {
  const expected = cleanSha(pin.expectedHeadSha);
  const live = cleanSha(liveHeadSha);
  const expBase = cleanSha(pin.expectedBaseSha);
  const curBase = cleanSha(liveBaseSha);
  const baseMoved = expBase !== null && curBase !== null && !sameHead(expBase, curBase);

  if (!expected || !live) {
    return {
      status: 'unknown_head',
      retainsIntendedRevision: false,
      needsReconfirmation: true,
      expectedHeadSha: expected ?? '',
      liveHeadSha: live,
      baseMoved,
      headline: 'PR revision couldn’t be verified',
      detail: `Confirm the current PR head before continuing with ${actionName}.`,
      confirmLabel: `Continue ${actionName} anyway`,
    };
  }

  if (!sameHead(expected, live)) {
    return {
      status: 'reconfirm_required',
      retainsIntendedRevision: false,
      needsReconfirmation: true,
      expectedHeadSha: expected,
      liveHeadSha: live,
      baseMoved,
      headline: `PR head moved (${shortRevision(expected)} → ${shortRevision(live)})`,
      detail: `A newer commit arrived after ${actionName} was prepared for ${shortRevision(expected)}. Reconfirm to target ${shortRevision(live)} or reload at the latest head.`,
      confirmLabel: `Reconfirm for ${shortRevision(live)}`,
    };
  }

  if (baseMoved) {
    return {
      status: 'reconfirm_required',
      retainsIntendedRevision: false,
      needsReconfirmation: true,
      expectedHeadSha: expected,
      liveHeadSha: live,
      baseMoved: true,
      headline: `Base branch moved (${shortRevision(expBase)} → ${shortRevision(curBase)})`,
      detail: `PR head ${shortRevision(live)} is unchanged, but the target branch advanced. Reconfirm before continuing with ${actionName}.`,
      confirmLabel: `Reconfirm against ${shortRevision(curBase)}`,
    };
  }

  return {
    status: 'matched',
    retainsIntendedRevision: true,
    needsReconfirmation: false,
    expectedHeadSha: expected,
    liveHeadSha: live,
    baseMoved: false,
    headline: `Pinned to ${shortRevision(live)}`,
    detail: `Matches the reviewed revision ${shortRevision(live)}.`,
    confirmLabel: `Apply at ${shortRevision(live)}`,
  };
}
