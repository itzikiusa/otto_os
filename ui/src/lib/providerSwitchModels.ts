// Provider & model negotiation — effort mapping proposals & confirmation,
// removed scheduled model detection, reasoning acknowledgement tracking,
// subagent tool availability comparison, modality-based equivalent model
// suggestions, time-to-first-useful-response comparison, and ack-gated
// in-place model/effort changes (OT-04.09, OT-04.10, OT-04.11, OT-04.14,
// OT-04.22, OT-04.23, OT-04.26).
import { plural } from './plural.ts';

// ---------------------------------------------------------------------------
// OT-04.09 — Offer to map unsupported effort levels to a confirmed alternative
// ---------------------------------------------------------------------------

export type EffortMappingDirection = 'exact' | 'downgrade' | 'upgrade';

export interface EffortMappingProposal {
  requestedEffort: string;
  targetProvider: string;
  targetAccountId?: string;
  targetModel?: string;
  supportedEfforts: string[];
  suggestedEffort?: string;
  direction: EffortMappingDirection;
  requiresConfirmation: boolean;
  confirmedEffort?: string;
  explanation: string;
}

export type EffortMappingOutcome =
  | { status: 'supported_directly'; effort: string }
  | { status: 'needs_confirmation'; proposal: EffortMappingProposal }
  | { status: 'provider_unavailable'; targetProvider: string; reason: string }
  | { status: 'no_effort_control'; targetProvider: string; requestedEffort: string };

function effortRank(raw: string): number {
  switch (raw.trim().toLowerCase()) {
    case 'none':
    case 'off':
      return 0;
    case 'minimal':
      return 1;
    case 'low':
      return 2;
    case 'medium':
    case 'default':
      return 3;
    case 'high':
      return 4;
    case 'xhigh':
    case 'extra_high':
      return 5;
    case 'max':
      return 6;
    case 'persistent':
      return 7;
    default:
      return 3;
  }
}

export function proposeEffortMapping(input: {
  requestedEffort: string;
  targetProvider: string;
  targetAccountId?: string;
  targetModel?: string;
  supportedEfforts: readonly string[];
  providerAvailable: boolean;
}): EffortMappingOutcome {
  if (!input.providerAvailable) {
    return {
      status: 'provider_unavailable',
      targetProvider: input.targetProvider,
      reason: `Provider '${input.targetProvider}' is unavailable; unable to negotiate effort '${input.requestedEffort}'.`,
    };
  }
  const wanted = input.requestedEffort.trim();
  const exact = input.supportedEfforts.find((e) => e.toLowerCase() === wanted.toLowerCase());
  if (exact) return { status: 'supported_directly', effort: exact };
  if (input.supportedEfforts.length === 0) {
    return {
      status: 'no_effort_control',
      targetProvider: input.targetProvider,
      requestedEffort: wanted,
    };
  }

  const wantedRank = effortRank(wanted);
  const ranked = [...input.supportedEfforts].sort((a, b) => {
    const ra = effortRank(a);
    const rb = effortRank(b);
    const da = Math.abs(ra - wantedRank);
    const db = Math.abs(rb - wantedRank);
    if (da !== db) return da - db;
    const ta = ra <= wantedRank ? 0 : 1;
    const tb = rb <= wantedRank ? 0 : 1;
    return ta - tb;
  });
  const suggested = ranked[0];
  const sRank = effortRank(suggested);
  const direction: EffortMappingDirection =
    sRank < wantedRank ? 'downgrade' : sRank > wantedRank ? 'upgrade' : 'exact';

  return {
    status: 'needs_confirmation',
    proposal: {
      requestedEffort: wanted,
      targetProvider: input.targetProvider,
      targetAccountId: input.targetAccountId,
      targetModel: input.targetModel,
      supportedEfforts: [...input.supportedEfforts],
      suggestedEffort: suggested,
      direction,
      requiresConfirmation: true,
      explanation: `Target '${input.targetProvider}' does not support reasoning effort '${wanted}' (supports: ${input.supportedEfforts.join(', ')}). Confirm mapping to '${suggested}' before launching.`,
    },
  };
}

export function confirmEffortMapping(
  proposal: EffortMappingProposal,
  chosenEffort: string,
): { ok: true; proposal: EffortMappingProposal } | { ok: false; error: string } {
  const trimmed = chosenEffort.trim();
  const matched = proposal.supportedEfforts.find((e) => e.toLowerCase() === trimmed.toLowerCase());
  if (!matched) {
    return {
      ok: false,
      error: `Effort '${trimmed}' is not supported by '${proposal.targetProvider}' (allowed: ${proposal.supportedEfforts.join(', ')}).`,
    };
  }
  return {
    ok: true,
    proposal: {
      ...proposal,
      confirmedEffort: matched,
      requiresConfirmation: false,
    },
  };
}

// ---------------------------------------------------------------------------
// OT-04.22 — Offer equivalent-model suggestions based on required modalities
// ---------------------------------------------------------------------------

export type ModelModality =
  | 'text'
  | 'vision'
  | 'code'
  | 'tool_calling'
  | 'structured_json'
  | 'reasoning'
  | 'audio'
  | 'long_context';

export type ModelTier = 'fast' | 'balanced' | 'frontier';

const TIER_RANK: Record<ModelTier, number> = { fast: 0, balanced: 1, frontier: 2 };

export interface CatalogModelDescriptor {
  provider: string;
  accountId?: string;
  modelId: string;
  displayName: string;
  modalities: ModelModality[];
  contextWindow: number;
  tier: ModelTier;
  providerAvailable: boolean;
}

export interface EquivalentModelSuggestion {
  provider: string;
  accountId?: string;
  modelId: string;
  displayName: string;
  tier: ModelTier;
  contextWindow: number;
  matchedModalities: ModelModality[];
  extraModalities: ModelModality[];
  reason: string;
}

export interface DisqualifiedModelCandidate {
  provider: string;
  accountId?: string;
  modelId: string;
  reason: string;
}

export interface EquivalentModelReport {
  requiredModalities: ModelModality[];
  minContextWindow: number;
  suggestions: EquivalentModelSuggestion[];
  disqualified: DisqualifiedModelCandidate[];
}

/** Infer accurate model capabilities matching `handoff.rs::model_supports_vision`
 *  so text-only models like `deepseek-r1`, `codestral`, `gpt-3.5`, and `o1-mini`
 *  are never misclassified as vision-capable (OT-04.22). */
export function inferModelModalities(provider: string, modelId: string): ModelModality[] {
  const m = modelId.trim().toLowerCase();
  const p = provider.trim().toLowerCase();
  const isTextOnly =
    m.includes('gpt-3.5') ||
    m.includes('o1-mini') ||
    m.includes('codestral') ||
    m.includes('deepseek-r1') ||
    m.includes('deepseek-coder') ||
    m.includes('text-only') ||
    m.includes('llama-3-8b') ||
    m.includes('llama-2') ||
    m.includes('gemma-2') ||
    m.includes('mistral-7b') ||
    m.includes('phi-3-mini');

  const isVisionModel =
    !isTextOnly &&
    (m.includes('claude') ||
      m.includes('sonnet') ||
      m.includes('opus') ||
      m.includes('haiku') ||
      m.includes('gpt-4o') ||
      m.includes('gpt-4.1') ||
      m.includes('gpt-5') ||
      m.includes('o1') ||
      m.includes('o3') ||
      m.includes('o4') ||
      m.includes('gemini') ||
      m.includes('vision') ||
      m.includes('vl') ||
      p === 'claude' ||
      p === 'gemini');

  const mods: ModelModality[] = ['text', 'code'];
  if (isVisionModel) mods.push('vision');
  if (!m.includes('gpt-3.5')) mods.push('tool_calling');
  if (
    m.includes('r1') ||
    m.includes('o1') ||
    m.includes('o3') ||
    m.includes('o4') ||
    m.includes('opus') ||
    m.includes('sonnet') ||
    m.includes('gpt-5') ||
    m.includes('gemini-2.5') ||
    m.includes('thinking')
  ) {
    mods.push('reasoning');
  }
  return mods;
}

/** Build a multi-account catalog of `CatalogModelDescriptor[]` across ALL
 *  configured providers and sibling named accounts so equivalent-model
 *  shortlists include cross-account & cross-provider alternatives (OT-04.22). */
export function buildMultiAccountModelCatalog(params: {
  providers: readonly string[];
  accounts: readonly { id: string; provider: string; label: string }[];
  providerModels: Readonly<Record<string, readonly { id: string; label?: string; context_window?: number }[]>>;
  accountModels?: Readonly<Record<string, readonly { id: string; label?: string; context_window?: number }[]>>;
  isProviderAvailable: (provider: string) => boolean;
}): CatalogModelDescriptor[] {
  const descriptors: CatalogModelDescriptor[] = [];
  const seen = new Set<string>();
  const pushModel = (
    provider: string,
    accountId: string | undefined,
    accountLabel: string | undefined,
    m: { id: string; label?: string; context_window?: number },
    available: boolean,
  ) => {
    const key = `${provider}::${accountId ?? 'default'}::${m.id}`;
    if (seen.has(key)) return;
    seen.add(key);
    const idLower = m.id.toLowerCase();
    const tier: ModelTier =
      idLower.includes('opus') || idLower.includes('gpt-5') || idLower.includes('pro')
        ? 'frontier'
        : idLower.includes('haiku') || idLower.includes('mini') || idLower.includes('flash')
          ? 'fast'
          : 'balanced';
    const baseName = m.label || m.id;
    descriptors.push({
      provider,
      accountId,
      modelId: m.id,
      displayName: accountLabel ? `${baseName} (${accountLabel})` : baseName,
      modalities: inferModelModalities(provider, m.id),
      contextWindow: m.context_window ?? (idLower.includes('gpt-3.5') ? 16_384 : 128_000),
      tier,
      providerAvailable: available,
    });
  };

  for (const prov of params.providers) {
    const avail = params.isProviderAvailable(prov);
    for (const m of params.providerModels[prov] ?? []) {
      pushModel(prov, undefined, undefined, m, avail);
    }
  }
  for (const acct of params.accounts) {
    const avail = params.isProviderAvailable(acct.provider);
    const list = params.accountModels?.[acct.id] ?? params.providerModels[acct.provider] ?? [];
    for (const m of list) {
      pushModel(acct.provider, acct.id, acct.label, m, avail);
    }
  }
  return descriptors;
}

export function suggestEquivalentModels(input: {
  requiredModalities: readonly ModelModality[];
  minContextWindow: number;
  preferredTier: ModelTier;
  catalog: readonly CatalogModelDescriptor[];
  excludedModelId?: string;
}): EquivalentModelReport {
  const required = Array.from(new Set(input.requiredModalities));
  const ranked: { tierDelta: number; ctx: number; suggestion: EquivalentModelSuggestion }[] = [];
  const disqualified: DisqualifiedModelCandidate[] = [];

  for (const desc of input.catalog) {
    if (
      input.excludedModelId &&
      desc.modelId.toLowerCase() === input.excludedModelId.toLowerCase()
    ) {
      continue;
    }
    if (!desc.providerAvailable) {
      disqualified.push({
        provider: desc.provider,
        accountId: desc.accountId,
        modelId: desc.modelId,
        reason: `Provider '${desc.provider}' is unavailable.`,
      });
      continue;
    }
    const offered = new Set(desc.modalities);
    const missing = required.filter((m) => !offered.has(m));
    if (missing.length > 0) {
      disqualified.push({
        provider: desc.provider,
        accountId: desc.accountId,
        modelId: desc.modelId,
        reason: `Missing required modalities: ${missing.join(', ')}.`,
      });
      continue;
    }
    if (desc.contextWindow < input.minContextWindow) {
      disqualified.push({
        provider: desc.provider,
        accountId: desc.accountId,
        modelId: desc.modelId,
        reason: `Context window ${desc.contextWindow} is below required ${input.minContextWindow}.`,
      });
      continue;
    }

    const extraModalities = desc.modalities.filter((m) => !required.includes(m));
    ranked.push({
      tierDelta: Math.abs(TIER_RANK[desc.tier] - TIER_RANK[input.preferredTier]),
      ctx: desc.contextWindow,
      suggestion: {
        provider: desc.provider,
        accountId: desc.accountId,
        modelId: desc.modelId,
        displayName: desc.displayName,
        tier: desc.tier,
        contextWindow: desc.contextWindow,
        matchedModalities: [...required],
        extraModalities,
        reason: `${desc.displayName} (${desc.provider}) covers ${plural(required.length, 'required modality', 'required modalities')} with a ${desc.contextWindow}t window.`,
      },
    });
  }

  ranked.sort((a, b) => {
    if (a.tierDelta !== b.tierDelta) return a.tierDelta - b.tierDelta;
    if (b.ctx !== a.ctx) return b.ctx - a.ctx;
    return a.suggestion.modelId.localeCompare(b.suggestion.modelId);
  });

  return {
    requiredModalities: required,
    minContextWindow: input.minContextWindow,
    suggestions: ranked.map((r) => r.suggestion),
    disqualified,
  };
}

// ---------------------------------------------------------------------------
// OT-04.10 — Detect a model removed between scheduling and launch
// ---------------------------------------------------------------------------

export interface ScheduledModelBinding {
  jobId: string;
  provider: string;
  accountId?: string;
  scheduledModel: string;
  requiredModalities: ModelModality[];
  minContextWindow: number;
  preferredTier: ModelTier;
  scheduledAtMs: number;
}

export type ScheduledModelStatus =
  | 'available'
  | 'model_removed'
  | 'provider_unavailable'
  | 'catalog_unavailable';

export interface ScheduledModelLaunchCheck {
  jobId: string;
  provider: string;
  accountId?: string;
  scheduledModel: string;
  status: ScheduledModelStatus;
  canLaunch: boolean;
  replacementSuggestions: EquivalentModelSuggestion[];
  message: string;
}

export function detectRemovedScheduledModel(
  binding: ScheduledModelBinding,
  liveCatalog: readonly CatalogModelDescriptor[] | undefined,
  providerAvailable: boolean,
): ScheduledModelLaunchCheck {
  if (!providerAvailable) {
    return {
      jobId: binding.jobId,
      provider: binding.provider,
      accountId: binding.accountId,
      scheduledModel: binding.scheduledModel,
      status: 'provider_unavailable',
      canLaunch: false,
      replacementSuggestions: [],
      message: `Cannot launch job '${binding.jobId}': provider '${binding.provider}' is unavailable; scheduled model '${binding.scheduledModel}' was not verified.`,
    };
  }
  if (!liveCatalog) {
    return {
      jobId: binding.jobId,
      provider: binding.provider,
      accountId: binding.accountId,
      scheduledModel: binding.scheduledModel,
      status: 'catalog_unavailable',
      canLaunch: false,
      replacementSuggestions: [],
      message: `Unable to verify scheduled model '${binding.scheduledModel}' for job '${binding.jobId}': account catalog is unavailable.`,
    };
  }

  const sameAccount = liveCatalog.filter(
    (m) => m.provider === binding.provider && (m.accountId ?? '') === (binding.accountId ?? ''),
  );
  const found = sameAccount.some(
    (m) => m.providerAvailable && m.modelId.toLowerCase() === binding.scheduledModel.toLowerCase(),
  );
  if (found) {
    return {
      jobId: binding.jobId,
      provider: binding.provider,
      accountId: binding.accountId,
      scheduledModel: binding.scheduledModel,
      status: 'available',
      canLaunch: true,
      replacementSuggestions: [],
      message: `Scheduled model '${binding.scheduledModel}' is available on '${binding.provider}'.`,
    };
  }

  const suggestions = suggestEquivalentModels({
    requiredModalities: binding.requiredModalities,
    minContextWindow: binding.minContextWindow,
    preferredTier: binding.preferredTier,
    catalog: sameAccount,
    excludedModelId: binding.scheduledModel,
  }).suggestions;

  return {
    jobId: binding.jobId,
    provider: binding.provider,
    accountId: binding.accountId,
    scheduledModel: binding.scheduledModel,
    status: 'model_removed',
    canLaunch: false,
    replacementSuggestions: suggestions,
    message: `Scheduled model '${binding.scheduledModel}' was removed from '${binding.provider}' between scheduling and launch; confirm a replacement model before running job '${binding.jobId}'.`,
  };
}

// ---------------------------------------------------------------------------
// OT-04.11 — Show whether the provider acknowledged the requested reasoning level
// ---------------------------------------------------------------------------

export type ReasoningAckStatus =
  | 'not_requested'
  | 'pending_acknowledgement'
  | 'acknowledged'
  | 'overridden_by_provider'
  | 'dropped_unsupported'
  | 'rejected';

export interface ReasoningAckRecord {
  provider: string;
  accountId?: string;
  turnId: string;
  requestedLevel?: string;
  acknowledgedLevel?: string;
  status: ReasoningAckStatus;
  acknowledgedAtMs?: number;
  summary: string;
}

export function createReasoningAckTracker(
  provider: string,
  accountId: string | undefined,
  turnId: string,
  requestedLevel?: string,
): ReasoningAckRecord {
  const req = requestedLevel?.trim() || undefined;
  if (!req) {
    return {
      provider,
      accountId,
      turnId,
      status: 'not_requested',
      summary: `Using '${provider}' default reasoning level.`,
    };
  }
  return {
    provider,
    accountId,
    turnId,
    requestedLevel: req,
    status: 'pending_acknowledgement',
    summary: `Waiting for '${provider}' to acknowledge reasoning level '${req}'.`,
  };
}

export function applyReasoningAcknowledgement(
  record: ReasoningAckRecord,
  appliedLevel: string,
  acknowledgedAtMs: number,
): ReasoningAckRecord {
  const applied = appliedLevel.trim();
  if (!record.requestedLevel) {
    return {
      ...record,
      acknowledgedLevel: applied,
      acknowledgedAtMs,
      status: 'acknowledged',
      summary: `Provider '${record.provider}' reported active reasoning level '${applied}'.`,
    };
  }
  if (record.requestedLevel.toLowerCase() === applied.toLowerCase()) {
    return {
      ...record,
      acknowledgedLevel: applied,
      acknowledgedAtMs,
      status: 'acknowledged',
      summary: `Provider '${record.provider}' acknowledged requested reasoning level '${applied}'.`,
    };
  }
  return {
    ...record,
    acknowledgedLevel: applied,
    acknowledgedAtMs,
    status: 'overridden_by_provider',
    summary: `Provider '${record.provider}' applied '${applied}' instead of requested reasoning level '${record.requestedLevel}'.`,
  };
}

export function markReasoningUnacknowledged(
  record: ReasoningAckRecord,
  rejected: boolean,
  reason: string,
): ReasoningAckRecord {
  const req = record.requestedLevel ?? 'default';
  return {
    ...record,
    status: rejected ? 'rejected' : 'dropped_unsupported',
    summary: rejected
      ? `Provider '${record.provider}' rejected reasoning level '${req}': ${reason}`
      : `Provider '${record.provider}' did not acknowledge reasoning level '${req}' (${reason}).`,
  };
}

export * from './providerSwitchRuntime.ts';
