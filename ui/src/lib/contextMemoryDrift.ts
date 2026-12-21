// Repeated large-file injection cost estimation and parent/child agent context
// drift detection (OT-07.24, OT-07.25).
import { estimateTokens, type ContextProvider } from './contextMemoryTypes.ts';
import { plural } from './plural.ts';

// ── OT-07.24: Estimate the cost of injecting a large file repeatedly ────────

export interface RepeatedInjectionCostInput {
  workspaceId: string;
  filePath: string;
  byteSize: number;
  contentSample?: string;
  turnsPerSession: number;
  sessionsPerWeek: number;
  inputPricePerMillionUsd: number;
  cacheReadMultiplier: number;
  cacheHitRate: number;
}

export interface RepeatedInjectionCostEstimate {
  workspaceId: string;
  filePath: string;
  tokensPerInjection: number;
  uncachedTokensPerSession: number;
  effectiveBilledTokensPerSession: number;
  estimatedSessionCostUsd: number;
  estimatedWeeklyCostUsd: number;
  estimatedMonthlyCostUsd: number;
  uncachedWeeklyCostUsd: number;
  severity: 'low' | 'moderate' | 'high' | 'critical';
  recommendation: string;
}

export function estimateRepeatedInjectionCost(
  input: RepeatedInjectionCostInput,
): RepeatedInjectionCostEstimate {
  const tokensPerInjection =
    input.contentSample && input.contentSample.length > 0
      ? Math.ceil(
          estimateTokens(input.contentSample) *
            Math.max(1, input.byteSize / input.contentSample.length),
        )
      : Math.ceil(input.byteSize / 4);
  const turns = Math.max(1, input.turnsPerSession);
  const sessions = Math.max(1, input.sessionsPerWeek);
  const price = Math.max(0, input.inputPricePerMillionUsd);
  const cacheMult = Math.min(1, Math.max(0, input.cacheReadMultiplier));
  const hitRate = Math.min(1, Math.max(0, input.cacheHitRate));

  const uncachedTokensPerSession = tokensPerInjection * turns;
  const repeatFactor = hitRate * cacheMult + (1 - hitRate);
  const effectiveBilledTokensPerSession = tokensPerInjection * (1 + (turns - 1) * repeatFactor);
  const perToken = price / 1_000_000;
  const roundUsd = (v: number) => Math.round(v * 10_000) / 10_000;

  const estimatedSessionCostUsd = roundUsd(effectiveBilledTokensPerSession * perToken);
  const estimatedWeeklyCostUsd = roundUsd(estimatedSessionCostUsd * sessions);
  const estimatedMonthlyCostUsd = roundUsd(estimatedWeeklyCostUsd * 4.33);
  const uncachedWeeklyCostUsd = roundUsd(uncachedTokensPerSession * sessions * perToken);

  let severity: RepeatedInjectionCostEstimate['severity'] = 'low';
  let recommendation = `${input.filePath} has low repeat injection cost (~${tokensPerInjection} tokens/turn).`;
  if (tokensPerInjection >= 12_000 || estimatedWeeklyCostUsd >= 15) {
    severity = 'critical';
    recommendation = `${input.filePath} adds ~${tokensPerInjection} tokens every turn; switch to a path-only reference or concise summary.`;
  } else if (tokensPerInjection >= 4_000 || estimatedWeeklyCostUsd >= 4) {
    severity = 'high';
    recommendation = `${input.filePath} is expensive over ${plural(turns, 'turn')}; consider one-turn omission or summarizing.`;
  } else if (tokensPerInjection >= 1_000 || estimatedWeeklyCostUsd >= 1) {
    severity = 'moderate';
    recommendation = `${input.filePath} carries moderate repeat load (~${tokensPerInjection} tokens/turn).`;
  }

  return {
    workspaceId: input.workspaceId,
    filePath: input.filePath,
    tokensPerInjection,
    uncachedTokensPerSession,
    effectiveBilledTokensPerSession,
    estimatedSessionCostUsd,
    estimatedWeeklyCostUsd,
    estimatedMonthlyCostUsd,
    uncachedWeeklyCostUsd,
    severity,
    recommendation,
  };
}

// ── OT-07.25: Detect context drift between child and parent agents ──────────

export interface AgentContextFingerprint {
  agentId: string;
  parentAgentId?: string | null;
  workspaceId: string;
  rootPath: string;
  provider: ContextProvider;
  contextVersion: number;
  bundleHash: string;
  soul?: string | null;
  skills: string[];
  decisionsHash: string;
  memoryIds: string[];
}

export interface ContextDriftReport {
  workspaceId: string;
  parentAgentId: string;
  childAgentId: string;
  drifted: boolean;
  crossWorkspaceMismatch: boolean;
  versionLag: number;
  severity: 'none' | 'minor' | 'major' | 'cross_project_violation';
  differences: Array<{ field: string; parentValue: string; childValue: string; detail: string }>;
  recommendedAction: string;
}

export function detectParentChildContextDrift(
  parent: AgentContextFingerprint,
  child: AgentContextFingerprint,
): ContextDriftReport {
  const differences: ContextDriftReport['differences'] = [];
  let rank = 0;
  const bump = (next: number) => {
    if (next > rank) rank = next;
  };

  const crossWorkspaceMismatch = parent.workspaceId !== child.workspaceId;
  if (crossWorkspaceMismatch) {
    bump(3);
    differences.push({
      field: 'workspaceId',
      parentValue: parent.workspaceId,
      childValue: child.workspaceId,
      detail: `Child agent ${child.agentId} is bound to ${child.workspaceId} instead of ${parent.workspaceId}`,
    });
  }

  const versionLag = parent.contextVersion - child.contextVersion;
  if (versionLag !== 0) {
    bump(2);
    differences.push({
      field: 'contextVersion',
      parentValue: `v${parent.contextVersion}`,
      childValue: `v${child.contextVersion}`,
      detail: `Child context v${child.contextVersion} differs from parent v${parent.contextVersion}`,
    });
  }

  if (parent.decisionsHash !== child.decisionsHash) {
    bump(2);
    differences.push({
      field: 'decisionsHash',
      parentValue: parent.decisionsHash,
      childValue: child.decisionsHash,
      detail: 'Shared workspace decisions diverged between parent and child agents',
    });
  }

  if ((parent.soul ?? null) !== (child.soul ?? null)) {
    bump(2);
    differences.push({
      field: 'soul',
      parentValue: parent.soul ?? '(none)',
      childValue: child.soul ?? '(none)',
      detail: 'Active soul differs between parent and child',
    });
  }

  const pSkills = [...new Set(parent.skills)].sort();
  const cSkills = [...new Set(child.skills)].sort();
  if (pSkills.join(',') !== cSkills.join(',')) {
    bump(1);
    differences.push({
      field: 'skills',
      parentValue: pSkills.join(', '),
      childValue: cSkills.join(', '),
      detail: 'Installed skill set differs between parent and child',
    });
  }

  const pMems = [...new Set(parent.memoryIds)].sort();
  const cMems = [...new Set(child.memoryIds)].sort();
  if (pMems.join(',') !== cMems.join(',')) {
    bump(1);
    differences.push({
      field: 'memoryIds',
      parentValue: pMems.join(', '),
      childValue: cMems.join(', '),
      detail: 'Recalled memory sets differ between parent and child',
    });
  }

  const severity: ContextDriftReport['severity'] =
    rank === 3 ? 'cross_project_violation' : rank === 2 ? 'major' : rank === 1 ? 'minor' : 'none';
  const recommendedAction =
    severity === 'cross_project_violation'
      ? 'Stop child agent immediately: child workspace boundary does not match parent workspace.'
      : severity === 'major'
        ? 'Send a reviewed decision delta update or re-provision the child bundle.'
        : severity === 'minor'
          ? 'Review skill/memory differences before merging child outputs.'
          : 'Parent and child contexts are aligned.';

  return {
    workspaceId: parent.workspaceId,
    parentAgentId: parent.agentId,
    childAgentId: child.agentId,
    drifted: differences.length > 0,
    crossWorkspaceMismatch,
    versionLag,
    severity,
    differences,
    recommendedAction,
  };
}
