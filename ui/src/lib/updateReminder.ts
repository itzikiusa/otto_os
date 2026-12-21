// ============================================================================
// OT-38.15: Preserve user-selected restart deferrals across launches
// ============================================================================

export type DeferralReason = 'for_hours' | 'until_tomorrow' | 'until_idle' | 'until_next_launch';

export interface RestartDeferral {
  version: string;
  until_epoch_secs: number;
  reason: DeferralReason;
  set_at: number;
}

export function createRestartDeferral(
  version: string,
  hours: number,
  reason: DeferralReason,
  nowSecs = Math.floor(Date.now() / 1000),
): RestartDeferral {
  const clampedHours = Math.max(1, Math.min(168, Math.round(hours)));
  return {
    version,
    until_epoch_secs: nowSecs + clampedHours * 3600,
    reason,
    set_at: nowSecs,
  };
}

export function isRestartDeferralActive(
  deferral: RestartDeferral | null | undefined,
  stagedVersion: string | null | undefined,
  nowSecs = Math.floor(Date.now() / 1000),
): boolean {
  if (!deferral || !stagedVersion) return false;
  return deferral.version === stagedVersion && nowSecs < deferral.until_epoch_secs;
}

// ============================================================================
// OT-38.16: Explain repeated background update failures in Settings
// ============================================================================

export type UpdateErrorKind = 'offline' | 'blocked' | 'disk' | 'verify' | 'failed';

export interface BackgroundFailureRecord {
  at: number;
  kind: UpdateErrorKind;
  message: string;
}

export interface BackgroundFailureHistory {
  consecutive_failures: number;
  first_failed_at: number | null;
  last_failed_at: number | null;
  /** Last actual successful updater check/contact timestamp (OT-38.27).
   *  Null when no background check ever succeeded (never conflated with last_failed_at). */
  last_successful_contact_at?: number | null;
  last_error_kind: UpdateErrorKind | null;
  last_message: string | null;
  recent: BackgroundFailureRecord[];
  explanation: string | null;
  remediation: string | null;
}

export function emptyFailureHistory(): BackgroundFailureHistory {
  return {
    consecutive_failures: 0,
    first_failed_at: null,
    last_failed_at: null,
    last_successful_contact_at: null,
    last_error_kind: null,
    last_message: null,
    recent: [],
    explanation: null,
    remediation: null,
  };
}

export function explainUpdateFailure(
  count: number,
  kind: UpdateErrorKind,
  message: string,
): { explanation: string; remediation: string } {
  const lead =
    count <= 1
      ? 'Last background update check encountered an error'
      : `${count} consecutive background update attempts encountered an error`;
  switch (kind) {
    case 'offline':
      return {
        explanation: `${lead} because GitHub release hosts weren’t reachable (${message}).`,
        remediation:
          'Check your network connection, VPN, or proxy rules for github.com and objects.githubusercontent.com.',
      };
    case 'disk':
      return {
        explanation: `${lead} due to low free disk space (${message}).`,
        remediation:
          'Free disk space in Settings > Storage so staging, rollback, and local drafts all fit.',
      };
    case 'verify':
      return {
        explanation: `${lead} because signature or release verification didn’t match (${message}).`,
        remediation:
          'Otto refused the unverified download to protect your installation. Retry later or download the signed release manually.',
      };
    case 'blocked':
      return {
        explanation: `${lead} because this copy of Otto can’t be updated in place (${message}).`,
        remediation: 'Move Otto.app into /Applications or ~/Applications and relaunch.',
      };
    default:
      return {
        explanation: `${lead}: ${message}.`,
        remediation: 'Run a manual Check for Updates in Settings > Updates or inspect the updater log.',
      };
  }
}

export function recordBackgroundUpdateFailure(
  prev: BackgroundFailureHistory,
  kind: UpdateErrorKind,
  message: string,
  nowSecs = Math.floor(Date.now() / 1000),
): BackgroundFailureHistory {
  const consecutive_failures = prev.consecutive_failures + 1;
  const recent = [...prev.recent, { at: nowSecs, kind, message }].slice(-8);
  const { explanation, remediation } = explainUpdateFailure(consecutive_failures, kind, message);
  return {
    consecutive_failures,
    first_failed_at: prev.first_failed_at ?? nowSecs,
    last_failed_at: nowSecs,
    last_successful_contact_at: prev.last_successful_contact_at ?? null,
    last_error_kind: kind,
    last_message: message,
    recent,
    explanation,
    remediation,
  };
}

/** Record an actual successful updater check/contact, resetting consecutive
 *  failures while keeping `last_successful_contact_at` accurate (OT-38.27). */
export function recordBackgroundUpdateSuccess(
  nowSecs = Math.floor(Date.now() / 1000),
): BackgroundFailureHistory {
  return {
    ...emptyFailureHistory(),
    last_successful_contact_at: nowSecs,
  };
}

/** Apply matching-version and expiry deferral check to the user-facing restart
 *  reminder version so deferred staged releases stay quiet across relaunches
 *  (OT-38.15). */
export function effectiveReadyVersionForReminder(
  state: {
    channel?: string;
    phase?: string;
    version?: string | null;
    restart_deferral?: RestartDeferral | null;
  } | null,
  nowSecs = Math.floor(Date.now() / 1000),
): string | null {
  if (!state || state.channel !== 'release' || !state.version) return null;
  if (state.phase !== 'staged' && state.phase !== 'restarting') return null;
  return isRestartDeferralActive(state.restart_deferral, state.version, nowSecs) ? null : state.version;
}
