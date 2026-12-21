// Provider runtime comparisons & live in-place negotiation — subagent tool
// availability comparison, time-to-first-useful-response comparison, and
// ack-gated in-place model/effort changes (OT-04.14, OT-04.23, OT-04.26).
import { accountIsolationKey } from './providerSwitchHandoff.ts';

// ---------------------------------------------------------------------------
// OT-04.14 — Compare provider tool availability before assigning a subagent
// ---------------------------------------------------------------------------

export interface SubagentToolRequirements {
  requiredTools: string[];
  optionalTools?: string[];
  requiresMcp?: boolean;
  requiresShell?: boolean;
  requiresFileEdit?: boolean;
  requiresWeb?: boolean;
}

export interface ProviderToolSurface {
  provider: string;
  accountId?: string;
  label: string;
  available: boolean;
  supportsMcp: boolean;
  supportsShell: boolean;
  supportsFileEdit: boolean;
  supportsWeb: boolean;
  tools: string[];
}

export interface SubagentToolCandidateReport {
  provider: string;
  accountId?: string;
  label: string;
  available: boolean;
  compatible: boolean;
  missingRequired: string[];
  missingOptional: string[];
  summary: string;
}

export interface SubagentToolComparisonReport {
  candidates: SubagentToolCandidateReport[];
  recommendedProvider?: string;
  recommendedAccountId?: string;
}

export function compareSubagentToolAvailability(
  req: SubagentToolRequirements,
  surfaces: readonly ProviderToolSurface[],
): SubagentToolComparisonReport {
  const candidates: SubagentToolCandidateReport[] = surfaces.map((s) => {
    const offered = new Set(s.tools.map((t) => t.trim().toLowerCase()).filter(Boolean));
    const missingRequired: string[] = [];
    if (req.requiresMcp && !s.supportsMcp) missingRequired.push('mcp');
    if (req.requiresShell && !s.supportsShell) missingRequired.push('shell');
    if (req.requiresFileEdit && !s.supportsFileEdit) missingRequired.push('file_edit');
    if (req.requiresWeb && !s.supportsWeb) missingRequired.push('web');
    for (const t of req.requiredTools) {
      const norm = t.trim().toLowerCase();
      if (norm && !offered.has(norm)) missingRequired.push(t.trim());
    }
    const missingOptional: string[] = [];
    for (const t of req.optionalTools ?? []) {
      const norm = t.trim().toLowerCase();
      if (norm && !offered.has(norm)) missingOptional.push(t.trim());
    }

    const compatible = s.available && missingRequired.length === 0;
    const summary = !s.available
      ? `${s.label} (${s.provider}): provider unavailable.`
      : compatible && missingOptional.length === 0
        ? `${s.label} (${s.provider}): all required and optional tools available.`
        : compatible
          ? `${s.label} (${s.provider}): meets all required tools (missing optional: ${missingOptional.join(', ')}).`
          : `${s.label} (${s.provider}): missing required tools: ${missingRequired.join(', ')}.`;

    return {
      provider: s.provider,
      accountId: s.accountId,
      label: s.label,
      available: s.available,
      compatible,
      missingRequired,
      missingOptional,
      summary,
    };
  });

  candidates.sort((a, b) => {
    if (a.compatible !== b.compatible) return a.compatible ? -1 : 1;
    if (a.available !== b.available) return a.available ? -1 : 1;
    if (a.missingRequired.length !== b.missingRequired.length) {
      return a.missingRequired.length - b.missingRequired.length;
    }
    if (a.missingOptional.length !== b.missingOptional.length) {
      return a.missingOptional.length - b.missingOptional.length;
    }
    return a.label.localeCompare(b.label);
  });

  const rec = candidates.find((c) => c.compatible);
  return {
    candidates,
    recommendedProvider: rec?.provider,
    recommendedAccountId: rec?.accountId,
  };
}

// ---------------------------------------------------------------------------
// OT-04.23 — Compare time to first useful response across configured providers
// ---------------------------------------------------------------------------

export interface ConfiguredProviderSlot {
  provider: string;
  accountId?: string;
  label: string;
  available: boolean;
}

export interface FirstUsefulResponseSample {
  provider: string;
  accountId?: string;
  model?: string;
  ttfrMs: number;
  recordedAtMs: number;
  outcome: 'useful' | 'error' | 'canceled';
}

export interface ProviderLatencySummary {
  isolationKey: string;
  provider: string;
  accountId?: string;
  label: string;
  available: boolean;
  usefulSampleCount: number;
  errorSampleCount: number;
  medianMs?: number;
  p90Ms?: number;
  minMs?: number;
  maxMs?: number;
  lastMs?: number;
}

function percentileSorted(sorted: readonly number[], pct: number): number | undefined {
  if (sorted.length === 0) return undefined;
  const idx = Math.floor(((sorted.length - 1) * pct) / 100);
  return sorted[idx];
}

export function compareTimeToFirstUsefulResponse(
  configured: readonly ConfiguredProviderSlot[],
  samples: readonly FirstUsefulResponseSample[],
): ProviderLatencySummary[] {
  const byKey = new Map<string, FirstUsefulResponseSample[]>();
  for (const s of samples) {
    const key = accountIsolationKey(s.provider, s.accountId);
    const list = byKey.get(key) ?? [];
    list.push(s);
    byKey.set(key, list);
  }

  const summaries: ProviderLatencySummary[] = configured.map((slot) => {
    const key = accountIsolationKey(slot.provider, slot.accountId);
    const slotSamples = byKey.get(key) ?? [];
    const useful = slotSamples
      .filter((s) => s.outcome === 'useful')
      .map((s) => s.ttfrMs)
      .sort((a, b) => a - b);
    const errorSampleCount = slotSamples.filter((s) => s.outcome === 'error').length;
    const latestUseful = slotSamples
      .filter((s) => s.outcome === 'useful')
      .sort((a, b) => b.recordedAtMs - a.recordedAtMs)[0];

    return {
      isolationKey: key,
      provider: slot.provider,
      accountId: slot.accountId,
      label: slot.label,
      available: slot.available,
      usefulSampleCount: useful.length,
      errorSampleCount,
      medianMs: percentileSorted(useful, 50),
      p90Ms: percentileSorted(useful, 90),
      minMs: useful[0],
      maxMs: useful[useful.length - 1],
      lastMs: latestUseful?.ttfrMs,
    };
  });

  return summaries.sort((a, b) => {
    if (a.available !== b.available) return a.available ? -1 : 1;
    const ma = a.medianMs ?? Number.MAX_SAFE_INTEGER;
    const mb = b.medianMs ?? Number.MAX_SAFE_INTEGER;
    if (ma !== mb) return ma - mb;
    return a.isolationKey.localeCompare(b.isolationKey);
  });
}

// ---------------------------------------------------------------------------
// OT-04.26 — Apply supported model or effort changes in place after adapter ack
// ---------------------------------------------------------------------------

export interface PendingInPlaceChange {
  requestId: string;
  previousModel?: string;
  previousEffort?: string;
  requestedModel?: string;
  requestedEffort?: string;
}

export interface InPlaceSessionState {
  sessionId: string;
  provider: string;
  accountId?: string;
  nativeThreadId?: string;
  providerAvailable: boolean;
  supportsLiveModelSwitch: boolean;
  supportsLiveEffortSwitch: boolean;
  supportedModels: string[];
  supportedEfforts: string[];
  activeModel?: string;
  activeEffort?: string;
  processGeneration: number;
  pendingChange?: PendingInPlaceChange;
}

export type InPlaceAdapterAck =
  | { ack: 'accepted'; requestId: string; appliedModel?: string; appliedEffort?: string }
  | { ack: 'rejected'; requestId: string; reason: string };

export type InPlaceChangeOutcome =
  | { outcome: 'staged_awaiting_ack'; requestId: string; processGeneration: number; state: InPlaceSessionState }
  | {
      outcome: 'applied_in_place';
      model?: string;
      effort?: string;
      processGeneration: number;
      nativeThreadPreserved: boolean;
      state: InPlaceSessionState;
    }
  | {
      outcome: 'rolled_back_after_rejection';
      restoredModel?: string;
      restoredEffort?: string;
      reason: string;
      state: InPlaceSessionState;
    }
  | { outcome: 'requires_respawn'; reason: string; state: InPlaceSessionState }
  | { outcome: 'unsupported_target'; reason: string; state: InPlaceSessionState }
  | { outcome: 'provider_unavailable'; reason: string; state: InPlaceSessionState }
  | { outcome: 'no_op'; state: InPlaceSessionState };

export function requestInPlaceModelOrEffortChange(
  state: InPlaceSessionState,
  requestId: string,
  req: { targetModel?: string; targetEffort?: string },
): InPlaceChangeOutcome {
  if (!state.providerAvailable) {
    return {
      outcome: 'provider_unavailable',
      reason: `Provider '${state.provider}' is unavailable; unable to apply live model or effort change.`,
      state,
    };
  }
  const wantedModel = req.targetModel?.trim() || undefined;
  const wantedEffort = req.targetEffort?.trim() || undefined;
  const modelChanges = wantedModel !== undefined && wantedModel !== state.activeModel;
  const effortChanges = wantedEffort !== undefined && wantedEffort !== state.activeEffort;
  if (!modelChanges && !effortChanges) {
    return { outcome: 'no_op', state };
  }

  if (modelChanges && wantedModel) {
    if (
      state.supportedModels.length > 0 &&
      !state.supportedModels.some((m) => m.toLowerCase() === wantedModel.toLowerCase())
    ) {
      return {
        outcome: 'unsupported_target',
        reason: `Model '${wantedModel}' is not in this isolated account’s supported catalog.`,
        state,
      };
    }
    if (!state.supportsLiveModelSwitch) {
      return {
        outcome: 'requires_respawn',
        reason: `Adapter '${state.provider}' does not support live in-place model switching; respawn required.`,
        state,
      };
    }
  }

  if (effortChanges && wantedEffort) {
    if (!state.supportedEfforts.some((e) => e.toLowerCase() === wantedEffort.toLowerCase())) {
      return {
        outcome: 'unsupported_target',
        reason: `Effort '${wantedEffort}' is not supported by '${state.provider}' (allowed: ${state.supportedEfforts.join(', ')}).`,
        state,
      };
    }
    if (!state.supportsLiveEffortSwitch) {
      return {
        outcome: 'requires_respawn',
        reason: `Adapter '${state.provider}' does not support live in-place effort switching; respawn required.`,
        state,
      };
    }
  }

  const nextState: InPlaceSessionState = {
    ...state,
    pendingChange: {
      requestId,
      previousModel: state.activeModel,
      previousEffort: state.activeEffort,
      requestedModel: modelChanges ? wantedModel : undefined,
      requestedEffort: effortChanges ? wantedEffort : undefined,
    },
  };
  return {
    outcome: 'staged_awaiting_ack',
    requestId,
    processGeneration: state.processGeneration,
    state: nextState,
  };
}

export function applyInPlaceAdapterAck(
  state: InPlaceSessionState,
  ack: InPlaceAdapterAck,
): InPlaceChangeOutcome {
  const pending = state.pendingChange;
  if (!pending || ack.requestId !== pending.requestId) {
    return { outcome: 'no_op', state };
  }
  if (ack.ack === 'accepted') {
    const activeModel = ack.appliedModel ?? pending.requestedModel ?? state.activeModel;
    const activeEffort = ack.appliedEffort ?? pending.requestedEffort ?? state.activeEffort;
    const nextState: InPlaceSessionState = {
      ...state,
      activeModel,
      activeEffort,
      pendingChange: undefined,
    };
    return {
      outcome: 'applied_in_place',
      model: activeModel,
      effort: activeEffort,
      processGeneration: state.processGeneration,
      nativeThreadPreserved: Boolean(state.nativeThreadId),
      state: nextState,
    };
  }
  const nextState: InPlaceSessionState = {
    ...state,
    activeModel: pending.previousModel,
    activeEffort: pending.previousEffort,
    pendingChange: undefined,
  };
  return {
    outcome: 'rolled_back_after_rejection',
    restoredModel: pending.previousModel,
    restoredEffort: pending.previousEffort,
    reason: ack.reason,
    state: nextState,
  };
}
