// ── OT-05.16: Preview affected tabs before changing an idle suspension policy ─

export interface IdlePolicySpec {
  /** Idle grace in seconds for user-started sessions (0 = never auto-suspend). */
  manualGraceSecs: number;
  /** Idle grace in seconds for engine/background sessions (0 = never auto-suspend). */
  engineGraceSecs: number;
}

export interface IdlePolicyTabCandidate {
  sessionId: string;
  name: string;
  status: 'idle' | 'working' | 'running' | 'suspended' | 'exited' | 'starting' | 'reconnectable';
  userStarted: boolean;
  watching?: boolean;
  lastActiveAtMs: number;
  stayAwakeMode?: 'off' | 'until_build_exits' | 'pinned';
}

export type IdlePolicyImpactKind =
  | 'will_suspend_immediately'
  | 'will_suspend_sooner'
  | 'protected_stay_awake'
  | 'protected_working'
  | 'unaffected';

export interface IdlePolicyTabImpact {
  sessionId: string;
  name: string;
  impact: IdlePolicyImpactKind;
  idleSecs: number;
  previousRemainingSecs: number | null;
  nextRemainingSecs: number | null;
  reason: string;
}

export interface IdlePolicyChangePreview {
  currentPolicy: IdlePolicySpec;
  nextPolicy: IdlePolicySpec;
  totalTabs: number;
  immediateSuspendCount: number;
  soonerSuspendCount: number;
  protectedCount: number;
  unaffectedCount: number;
  impacts: IdlePolicyTabImpact[];
}

/**
 * Preview which open tabs will suspend immediately, suspend sooner, stay
 * protected, or remain unaffected BEFORE applying a new idle suspension policy
 * (OT-05.16).
 */
export function previewIdlePolicyChange(
  tabs: readonly IdlePolicyTabCandidate[],
  currentPolicy: IdlePolicySpec,
  nextPolicy: IdlePolicySpec,
  nowMs: number,
): IdlePolicyChangePreview {
  const impacts: IdlePolicyTabImpact[] = [];
  let immediateSuspendCount = 0;
  let soonerSuspendCount = 0;
  let protectedCount = 0;
  let unaffectedCount = 0;

  for (const tab of tabs) {
    const idleSecs = Math.max(0, Math.floor((nowMs - tab.lastActiveAtMs) / 1000));
    const curGrace = tab.userStarted ? currentPolicy.manualGraceSecs : currentPolicy.engineGraceSecs;
    const nxtGrace = tab.userStarted ? nextPolicy.manualGraceSecs : nextPolicy.engineGraceSecs;
    const prevRem = curGrace > 0 ? Math.max(0, curGrace - idleSecs) : null;
    const nextRem = nxtGrace > 0 ? Math.max(0, nxtGrace - idleSecs) : null;

    if (tab.watching || tab.status === 'working' || tab.status === 'running' || tab.status === 'starting') {
      protectedCount++;
      impacts.push({
        sessionId: tab.sessionId,
        name: tab.name,
        impact: 'protected_working',
        idleSecs,
        previousRemainingSecs: prevRem,
        nextRemainingSecs: nextRem,
        reason: tab.watching ? 'A viewer is attached.' : 'Actively running — will not suspend while busy.',
      });
      continue;
    }

    if (tab.status !== 'idle') {
      unaffectedCount++;
      impacts.push({
        sessionId: tab.sessionId,
        name: tab.name,
        impact: 'unaffected',
        idleSecs,
        previousRemainingSecs: prevRem,
        nextRemainingSecs: nextRem,
        reason: 'Session is already suspended or stopped.',
      });
      continue;
    }

    if (tab.stayAwakeMode === 'pinned' || tab.stayAwakeMode === 'until_build_exits') {
      protectedCount++;
      impacts.push({
        sessionId: tab.sessionId,
        name: tab.name,
        impact: 'protected_stay_awake',
        idleSecs,
        previousRemainingSecs: prevRem,
        nextRemainingSecs: nextRem,
        reason:
          tab.stayAwakeMode === 'until_build_exits'
            ? 'Protected until its current build exits.'
            : 'Pinned to stay awake.',
      });
      continue;
    }

    if (nxtGrace !== curGrace && nxtGrace > 0 && idleSecs >= nxtGrace) {
      immediateSuspendCount++;
      impacts.push({
        sessionId: tab.sessionId,
        name: tab.name,
        impact: 'will_suspend_immediately',
        idleSecs,
        previousRemainingSecs: prevRem,
        nextRemainingSecs: 0,
        reason: `Idle for ${Math.floor(idleSecs / 60)}m — exceeds the new ${Math.floor(nxtGrace / 60)}m limit and will suspend immediately.`,
      });
      continue;
    }

    if (
      nextRem !== null &&
      (prevRem === null || nextRem < prevRem)
    ) {
      soonerSuspendCount++;
      impacts.push({
        sessionId: tab.sessionId,
        name: tab.name,
        impact: 'will_suspend_sooner',
        idleSecs,
        previousRemainingSecs: prevRem,
        nextRemainingSecs: nextRem,
        reason: `Will suspend in ${Math.max(1, Math.ceil(nextRem / 60))}m under the new policy.`,
      });
      continue;
    }

    unaffectedCount++;
    impacts.push({
      sessionId: tab.sessionId,
      name: tab.name,
      impact: 'unaffected',
      idleSecs,
      previousRemainingSecs: prevRem,
      nextRemainingSecs: nextRem,
      reason: nxtGrace === 0 ? 'Auto-suspend disabled under the new policy.' : 'Grace window is unchanged or longer.',
    });
  }

  return {
    currentPolicy: { ...currentPolicy },
    nextPolicy: { ...nextPolicy },
    totalTabs: tabs.length,
    immediateSuspendCount,
    soonerSuspendCount,
    protectedCount,
    unaffectedCount,
    impacts,
  };
}
