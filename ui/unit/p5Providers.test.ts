// Pass 5 verification suite for Area 11: Providers and account switching
// Covers all 23 tasks (OT-04.04 .. OT-04.26) with two isolated accounts
// (acct-work, acct-personal) and one unavailable provider (grok), proving
// account isolation and distinct history across every scenario.
import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
  type AccountChangeBoundary,
  type AccountIdentity,
  type HandoffSourceTurn,
  accountIsolationKey,
  buildAccountHandoffPreview,
  estimateTokensForDestination,
  exportConversationHistoryWithAccountLabels,
  modelSupportsVision,
  resolveDestinationTokenizer,
  traceResumedAccountLineage,
} from '../src/lib/providerSwitchHandoff.ts';

import {
  type AccountBoundJob,
  type AccountProfileEntry,
  type AccountQuotaSnapshot,
  type AdapterExecutableReport,
  type FallbackBillingProfile,
  type ProviderAccountAliasRecord,
  attributeNativeLoginFailure,
  compareAccountQuotas,
  diffNativeProfileOverrides,
  evaluateAccountHealthProbes,
  evaluateFallbackBilling,
  evaluateWorkspaceAccountPin,
  identifyAffectedJobsForProfileChange,
  migrateJobsAndRetireAccount,
  recordQuotaProbe,
  renameAccountDisplayName,
  resolveAccountByAlias,
  summarizeAdapterExecutables,
} from '../src/lib/providerSwitchAccounts.ts';

import {
  type CatalogModelDescriptor,
  type ConfiguredProviderSlot,
  type FirstUsefulResponseSample,
  type InPlaceSessionState,
  type ProviderToolSurface,
  type ScheduledModelBinding,
  applyInPlaceAdapterAck,
  applyReasoningAcknowledgement,
  compareSubagentToolAvailability,
  compareTimeToFirstUsefulResponse,
  confirmEffortMapping,
  createReasoningAckTracker,
  detectRemovedScheduledModel,
  markReasoningUnacknowledged,
  proposeEffortMapping,
  requestInPlaceModelOrEffortChange,
  suggestEquivalentModels,
} from '../src/lib/providerSwitchModels.ts';

// Shared two-isolated-accounts + one-unavailable-provider fixture.
const WORK_ACCOUNT: AccountIdentity = {
  provider: 'claude',
  accountId: 'acct-work',
  label: 'Work',
  profileHome: '/data/profiles/claude-work',
  available: true,
};

const PERSONAL_ACCOUNT: AccountIdentity = {
  provider: 'codex',
  accountId: 'acct-personal',
  label: 'Personal',
  profileHome: '/data/profiles/codex-personal',
  available: true,
};

const UNAVAILABLE_GROK: AccountIdentity = {
  provider: 'grok',
  label: 'Grok CLI',
  available: false,
  unavailableReason: "CLI binary 'grok' not found on PATH",
};

const SAMPLE_TURNS: HandoffSourceTurn[] = [
  {
    turnId: 't1',
    turnNumber: 1,
    provider: 'claude',
    accountId: 'acct-work',
    userMessages: ['Draft initial billing schema for Work tenant'],
    assistantMessage: 'Drafted billing_work.sql',
    filesChanged: ['billing_work.sql'],
    images: [
      {
        attachmentId: 'img-scratch',
        turnId: 't1',
        turnNumber: 1,
        mime: 'image/png',
        name: 'whiteboard-scratch.png',
      },
    ],
  },
  {
    turnId: 't2',
    turnNumber: 2,
    provider: 'claude',
    accountId: 'acct-work',
    userMessages: ['Inspect updated architecture diagram'],
    assistantMessage: 'Verified service isolation boundaries.',
    filesChanged: ['docs/arch.md'],
    images: [
      {
        attachmentId: 'img-arch',
        turnId: 't2',
        turnNumber: 2,
        mime: 'image/png',
        name: 'architecture.png',
      },
    ],
  },
];

// ---------------------------------------------------------------------------
// OT-04.04 — Preview what the destination account will receive in a handoff
// ---------------------------------------------------------------------------
test('OT-04.04: preview what destination account will receive with two isolated accounts and one unavailable provider', () => {
  const preview = buildAccountHandoffPreview({
    sourceAccount: WORK_ACCOUNT,
    destinationAccount: PERSONAL_ACCOUNT,
    destinationModel: 'gpt-5-codex',
    pinnedDecisions: ['Keep Work credentials isolated from Personal profile.'],
    turns: SAMPLE_TURNS,
  });

  assert.equal(preview.canTransfer, true);
  assert.equal(preview.accountsDistinct, true);
  assert.notEqual(
    accountIsolationKey(WORK_ACCOUNT.provider, WORK_ACCOUNT.accountId),
    accountIsolationKey(PERSONAL_ACCOUNT.provider, PERSONAL_ACCOUNT.accountId),
  );
  assert.match(preview.payloadText, /Keep Work credentials isolated/);
  assert.match(preview.payloadText, /Draft initial billing schema/);
  assert.match(preview.isolationNotice, /acct-work/);
  assert.match(preview.isolationNotice, /acct-personal/);

  const blocked = buildAccountHandoffPreview({
    sourceAccount: WORK_ACCOUNT,
    destinationAccount: UNAVAILABLE_GROK,
    destinationModel: 'grok-3',
    turns: SAMPLE_TURNS,
  });
  assert.equal(blocked.canTransfer, false);
  assert.equal(blocked.payloadText, '');
  assert.match(blocked.blockedReason ?? '', /not found on PATH/);
});

// ---------------------------------------------------------------------------
// OT-04.05 — Reattach selected images explicitly when the target supports vision
// ---------------------------------------------------------------------------
test('OT-04.05: explicitly reattach selected images only when target supports vision', () => {
  assert.equal(modelSupportsVision('codex', 'gpt-5-codex'), true);
  assert.equal(modelSupportsVision('pi', 'deepseek-coder'), false);

  // Vision-capable Personal account receives ONLY the explicitly selected image.
  const visionPreview = buildAccountHandoffPreview({
    sourceAccount: WORK_ACCOUNT,
    destinationAccount: PERSONAL_ACCOUNT,
    destinationModel: 'gpt-5-codex',
    turns: SAMPLE_TURNS,
    reattachImageIds: ['img-arch'],
  });
  assert.equal(visionPreview.targetSupportsVision, true);
  assert.deepEqual(
    visionPreview.reattachedImages.map((i) => i.attachmentId),
    ['img-arch'],
  );
  assert.equal(visionPreview.imagesOmittedCount, 1); // img-scratch was NOT selected
  assert.equal(visionPreview.blockedImageReattachments.length, 0);
  assert.match(visionPreview.payloadText, /architecture\.png/);
  assert.doesNotMatch(visionPreview.payloadText, /whiteboard-scratch\.png/);

  // Non-vision target blocks image reattachment cleanly without dropping source history.
  const textOnlyPreview = buildAccountHandoffPreview({
    sourceAccount: WORK_ACCOUNT,
    destinationAccount: { ...PERSONAL_ACCOUNT, provider: 'pi' },
    destinationModel: 'deepseek-coder',
    turns: SAMPLE_TURNS,
    reattachImageIds: ['img-arch'],
  });
  assert.equal(textOnlyPreview.targetSupportsVision, false);
  assert.equal(textOnlyPreview.reattachedImages.length, 0);
  assert.equal(textOnlyPreview.blockedImageReattachments.length, 1);
  assert.match(textOnlyPreview.blockedImageReattachments[0].reason, /does not support vision/);

  // Unavailable provider cannot receive images.
  const unavailPreview = buildAccountHandoffPreview({
    sourceAccount: WORK_ACCOUNT,
    destinationAccount: UNAVAILABLE_GROK,
    turns: SAMPLE_TURNS,
    reattachImageIds: ['img-arch'],
  });
  assert.equal(unavailPreview.canTransfer, false);
  assert.equal(unavailPreview.reattachedImages.length, 0);
});

// ---------------------------------------------------------------------------
// OT-04.06 — Compare account quotas in the switcher using last successful readings
// ---------------------------------------------------------------------------
test('OT-04.06: compare account quotas using last successful readings across transient errors and unavailable provider', () => {
  let work: AccountQuotaSnapshot = {
    provider: 'claude',
    accountId: 'acct-work',
    label: 'Work',
    providerAvailable: true,
  };
  let personal: AccountQuotaSnapshot = {
    provider: 'claude',
    accountId: 'acct-personal',
    label: 'Personal',
    providerAvailable: true,
  };
  const grok: AccountQuotaSnapshot = {
    provider: 'grok',
    label: 'Grok CLI',
    providerAvailable: false,
    remainingPct: 95,
    lastSuccessfulAtMs: 5_000,
    lastProbeError: 'CLI missing',
  };

  work = recordQuotaProbe(work, 10_000, { ok: true, remainingPct: 40, usedUnits: 60, limitUnits: 100 });
  personal = recordQuotaProbe(personal, 10_000, { ok: true, remainingPct: 85, usedUnits: 15, limitUnits: 100 });
  // Transient probe error on Personal must preserve 85% reading.
  personal = recordQuotaProbe(personal, 11_000, { ok: false, error: 'HTTP 429 rate limited' });

  const compared = compareAccountQuotas([work, personal, grok], 11_500, 60_000);
  assert.equal(compared[0].accountId, 'acct-personal');
  assert.equal(compared[0].remainingPct, 85);
  assert.equal(compared[0].freshness, 'stale');
  assert.equal(compared[1].accountId, 'acct-work');
  assert.equal(compared[1].remainingPct, 40);
  assert.equal(compared[1].freshness, 'fresh');
  assert.equal(compared[2].provider, 'grok');
  assert.equal(compared[2].freshness, 'provider_unavailable');
  assert.equal(compared[2].remainingPct, 95);
});

// ---------------------------------------------------------------------------
// OT-04.07 — Pin an approved set of accounts to a workspace
// ---------------------------------------------------------------------------
test('OT-04.07: pin approved accounts to workspace, blocking unpinned and unavailable accounts', () => {
  const policy = {
    workspaceId: 'ws-enterprise',
    approvedAccountIds: ['acct-work'],
    allowDefaultCli: false,
    enforceStrict: true,
  };
  const work = evaluateWorkspaceAccountPin(policy, 'claude', 'acct-work', 'Work', true);
  const personal = evaluateWorkspaceAccountPin(policy, 'codex', 'acct-personal', 'Personal', true);
  const grok = evaluateWorkspaceAccountPin(policy, 'grok', undefined, 'Grok CLI', false);

  assert.equal(work.verdict, 'approved');
  assert.equal(work.selectable, true);
  assert.equal(personal.verdict, 'unapproved_blocked');
  assert.equal(personal.selectable, false);
  assert.equal(grok.verdict, 'provider_unavailable');
  assert.equal(grok.selectable, false);
});

// ---------------------------------------------------------------------------
// OT-04.08 — Label account changes in exported conversation history
// ---------------------------------------------------------------------------
test('OT-04.08: label account changes in exported conversation history keeping two accounts distinct', () => {
  const turns: HandoffSourceTurn[] = [
    SAMPLE_TURNS[0],
    {
      turnId: 't2',
      turnNumber: 2,
      provider: 'codex',
      accountId: 'acct-personal',
      userMessages: ['Review migration from Personal account'],
      assistantMessage: 'Reviewed independently.',
      filesChanged: [],
      images: [],
    },
  ];
  const boundaries: AccountChangeBoundary[] = [
    {
      boundaryItemId: 'b-1',
      ordinal: 10,
      beforeTurnIndex: 1,
      fromProvider: 'claude',
      fromAccountId: 'acct-work',
      toProvider: 'codex',
      toAccountId: 'acct-personal',
      fromModel: 'claude-sonnet-4',
      toModel: 'gpt-5-codex',
      turnsHandedOver: 1,
      turnsOmitted: 0,
    },
  ];
  const exported = exportConversationHistoryWithAccountLabels(
    'sess-export-1',
    'claude',
    'acct-work',
    turns,
    boundaries,
    { 'acct-work': 'Work', 'acct-personal': 'Personal' },
  );

  assert.equal(exported.accountChanges.length, 1);
  assert.equal(exported.accountChanges[0].kind, 'provider_and_account_switch');
  assert.match(
    exported.markdown,
    /Provider & account change: claude \(Work · acct-work\) → codex \(Personal · acct-personal\) \[model: claude-sonnet-4 → gpt-5-codex\]/,
  );
  assert.equal(exported.turnsByAccount['claude::acct-work'], 1);
  assert.equal(exported.turnsByAccount['codex::acct-personal'], 1);
  assert.equal(exported.turnsByAccount['grok::default'], undefined);
});

// ---------------------------------------------------------------------------
// OT-04.09 — Offer to map unsupported effort levels to a confirmed alternative
// ---------------------------------------------------------------------------
test('OT-04.09: propose and require confirmation for unsupported effort levels', () => {
  const outcome = proposeEffortMapping({
    requestedEffort: 'xhigh',
    targetProvider: 'claude',
    targetAccountId: 'acct-work',
    targetModel: 'claude-sonnet-4',
    supportedEfforts: ['low', 'medium', 'high'],
    providerAvailable: true,
  });
  assert.equal(outcome.status, 'needs_confirmation');
  assert.equal(outcome.proposal.suggestedEffort, 'high');
  assert.equal(outcome.proposal.direction, 'downgrade');
  assert.equal(outcome.proposal.requiresConfirmation, true);
  assert.equal(outcome.proposal.confirmedEffort, undefined);

  const invalid = confirmEffortMapping(outcome.proposal, 'xhigh');
  assert.equal(invalid.ok, false);

  const confirmed = confirmEffortMapping(outcome.proposal, 'high');
  assert.equal(confirmed.ok, true);
  if (confirmed.ok) {
    assert.equal(confirmed.proposal.confirmedEffort, 'high');
    assert.equal(confirmed.proposal.requiresConfirmation, false);
  }

  const unavail = proposeEffortMapping({
    requestedEffort: 'high',
    targetProvider: 'grok',
    supportedEfforts: [],
    providerAvailable: false,
  });
  assert.equal(unavail.status, 'provider_unavailable');
});

// ---------------------------------------------------------------------------
// OT-04.10 — Detect a model removed between scheduling and launch
// ---------------------------------------------------------------------------
test('OT-04.10: detect a model removed between scheduling and launch without crossing accounts', () => {
  const catalog: CatalogModelDescriptor[] = [
    {
      provider: 'claude',
      accountId: 'acct-work',
      modelId: 'claude-sonnet-4',
      displayName: 'Claude Sonnet 4',
      modalities: ['text', 'vision', 'code', 'tool_calling'],
      contextWindow: 200_000,
      tier: 'balanced',
      providerAvailable: true,
    },
    // Same deprecated model exists on Personal account only — must NOT leak into Work!
    {
      provider: 'claude',
      accountId: 'acct-personal',
      modelId: 'claude-3-5-sonnet-old',
      displayName: 'Old Sonnet',
      modalities: ['text', 'vision', 'code'],
      contextWindow: 200_000,
      tier: 'balanced',
      providerAvailable: true,
    },
  ];
  const binding: ScheduledModelBinding = {
    jobId: 'job-nightly',
    provider: 'claude',
    accountId: 'acct-work',
    scheduledModel: 'claude-3-5-sonnet-old',
    requiredModalities: ['vision', 'code'],
    minContextWindow: 100_000,
    preferredTier: 'balanced',
    scheduledAtMs: 1_000,
  };

  const removed = detectRemovedScheduledModel(binding, catalog, true);
  assert.equal(removed.status, 'model_removed');
  assert.equal(removed.canLaunch, false);
  assert.equal(removed.replacementSuggestions.length, 1);
  assert.equal(removed.replacementSuggestions[0].modelId, 'claude-sonnet-4');
  assert.equal(removed.replacementSuggestions[0].accountId, 'acct-work');

  const unavail = detectRemovedScheduledModel(
    { ...binding, provider: 'grok', accountId: undefined },
    catalog,
    false,
  );
  assert.equal(unavail.status, 'provider_unavailable');
});

// ---------------------------------------------------------------------------
// OT-04.11 — Show whether the provider acknowledged the requested reasoning level
// ---------------------------------------------------------------------------
test('OT-04.11: show provider reasoning acknowledgement status per isolated account', () => {
  let workAck = createReasoningAckTracker('codex', 'acct-work', 'turn-w1', 'high');
  assert.equal(workAck.status, 'pending_acknowledgement');
  workAck = applyReasoningAcknowledgement(workAck, 'high', 5_000);
  assert.equal(workAck.status, 'acknowledged');
  assert.equal(workAck.acknowledgedLevel, 'high');

  let personalAck = createReasoningAckTracker('codex', 'acct-personal', 'turn-p1', 'xhigh');
  personalAck = applyReasoningAcknowledgement(personalAck, 'high', 6_000);
  assert.equal(personalAck.status, 'overridden_by_provider');

  let grokAck = createReasoningAckTracker('grok', undefined, 'turn-g1', 'high');
  grokAck = markReasoningUnacknowledged(grokAck, false, 'provider unavailable');
  assert.equal(grokAck.status, 'dropped_unsupported');
});

// ---------------------------------------------------------------------------
// OT-04.12 — Estimate handoff size using the destination tokenizer where available
// ---------------------------------------------------------------------------
test('OT-04.12: estimate handoff size using destination tokenizer with clean fallback', () => {
  const sample = 'const config = { provider: "codex", isolated: true, tokens: [1, 2, 3] };';
  assert.equal(resolveDestinationTokenizer('codex', 'gpt-5-codex'), 'openai:o200k_base');
  assert.equal(resolveDestinationTokenizer('claude', 'claude-sonnet-4'), 'anthropic:claude_bpe');
  assert.equal(resolveDestinationTokenizer('grok', 'grok-3'), 'generic:bpe_fallback');

  const codexEst = estimateTokensForDestination(sample, 'codex', 'gpt-5-codex');
  const claudeEst = estimateTokensForDestination(sample, 'claude', 'claude-sonnet-4');
  const fallbackEst = estimateTokensForDestination(sample, 'grok', 'grok-3');

  assert.equal(codexEst.exactMatch, true);
  assert.equal(claudeEst.exactMatch, true);
  assert.equal(fallbackEst.exactMatch, false);
  assert.equal(fallbackEst.tokens, fallbackEst.fallbackTokens);
  assert.ok(codexEst.tokens > 0 && claudeEst.tokens > 0);
  assert.notEqual(codexEst.tokenizerName, claudeEst.tokenizerName);
});

// ---------------------------------------------------------------------------
// OT-04.13 — Allow exclusion of particular old turns from provider transfer
// ---------------------------------------------------------------------------
test('OT-04.13: exclude particular old turns from transfer without mutating source account history', () => {
  const originalCount = SAMPLE_TURNS.length;
  const preview = buildAccountHandoffPreview({
    sourceAccount: WORK_ACCOUNT,
    destinationAccount: PERSONAL_ACCOUNT,
    destinationModel: 'gpt-5-codex',
    turns: SAMPLE_TURNS,
    excludedTurnNumbers: [1],
  });

  assert.equal(preview.canTransfer, true);
  assert.deepEqual(preview.includedTurnNumbers, [2]);
  assert.deepEqual(
    preview.excludedTurnPreviews.map((t) => t.turnNumber),
    [1],
  );
  assert.doesNotMatch(preview.payloadText, /Draft initial billing schema/);
  assert.match(preview.payloadText, /Inspect updated architecture diagram/);
  // Source turns array remains untouched.
  assert.equal(SAMPLE_TURNS.length, originalCount);
});

// ---------------------------------------------------------------------------
// OT-04.14 — Compare provider tool availability before assigning a subagent
// ---------------------------------------------------------------------------
test('OT-04.14: compare provider tool availability before assigning a subagent', () => {
  const surfaces: ProviderToolSurface[] = [
    {
      provider: 'claude',
      accountId: 'acct-work',
      label: 'Claude Work',
      available: true,
      supportsMcp: true,
      supportsShell: true,
      supportsFileEdit: true,
      supportsWeb: true,
      tools: ['bash', 'edit', 'read', 'web_search'],
    },
    {
      provider: 'pi',
      accountId: 'acct-personal',
      label: 'Pi Personal',
      available: true,
      supportsMcp: false,
      supportsShell: true,
      supportsFileEdit: true,
      supportsWeb: false,
      tools: ['bash', 'edit'],
    },
    {
      provider: 'grok',
      label: 'Grok CLI',
      available: false,
      supportsMcp: true,
      supportsShell: true,
      supportsFileEdit: true,
      supportsWeb: true,
      tools: ['bash', 'edit', 'read'],
    },
  ];
  const cmp = compareSubagentToolAvailability(
    {
      requiredTools: ['bash', 'edit'],
      optionalTools: ['web_search'],
      requiresMcp: true,
      requiresShell: true,
      requiresFileEdit: true,
    },
    surfaces,
  );
  assert.equal(cmp.recommendedProvider, 'claude');
  assert.equal(cmp.recommendedAccountId, 'acct-work');
  assert.equal(cmp.candidates[0].compatible, true);
  assert.equal(cmp.candidates[1].compatible, false);
  assert.ok(cmp.candidates[1].missingRequired.includes('mcp'));
  assert.equal(cmp.candidates[2].available, false);
});

// ---------------------------------------------------------------------------
// OT-04.15 — Test sign-in separately from model catalog availability
// ---------------------------------------------------------------------------
test('OT-04.15: test sign-in independently from model catalog availability', () => {
  const workHealth = evaluateAccountHealthProbes(
    'codex',
    'acct-work',
    'Work',
    { status: 'signed_in', checkedAtMs: 1000, profileHome: '/profiles/work', detail: 'session active' },
    { status: 'fetch_error', checkedAtMs: 1005, models: [], detail: 'catalog endpoint 503' },
  );
  assert.equal(workHealth.composite, 'signed_in_catalog_unavailable');
  assert.equal(workHealth.signIn.status, 'signed_in');
  assert.equal(workHealth.catalog.status, 'fetch_error');

  const personalHealth = evaluateAccountHealthProbes(
    'codex',
    'acct-personal',
    'Personal',
    { status: 'signed_out', checkedAtMs: 1000, profileHome: '/profiles/personal', detail: 'expired token' },
    { status: 'cached_stale', checkedAtMs: 1005, models: ['gpt-5-codex'], detail: 'cached catalog' },
  );
  assert.equal(personalHealth.composite, 'signed_out_catalog_cached');

  const grokHealth = evaluateAccountHealthProbes(
    'grok',
    undefined,
    'Grok CLI',
    { status: 'provider_unavailable', checkedAtMs: 1000, detail: 'binary missing' },
    { status: 'provider_unavailable', checkedAtMs: 1000, models: [], detail: 'binary missing' },
  );
  assert.equal(grokHealth.composite, 'provider_unavailable');
});

// ---------------------------------------------------------------------------
// OT-04.16 — Identify queued jobs affected by a profile rename or retirement
// ---------------------------------------------------------------------------
test('OT-04.16: identify queued jobs affected by profile rename or retirement without touching sibling accounts', () => {
  const jobs: AccountBoundJob[] = [
    {
      jobId: 'job-w1',
      title: 'Work nightly review',
      kind: 'scheduled_task',
      provider: 'claude',
      accountId: 'acct-work',
      accountAlias: 'claude-work',
      workspaceId: 'ws-1',
    },
    {
      jobId: 'job-p1',
      title: 'Personal weekly summary',
      kind: 'scheduled_task',
      provider: 'claude',
      accountId: 'acct-personal',
      accountAlias: 'claude-personal',
      workspaceId: 'ws-1',
    },
  ];

  const renameImpact = identifyAffectedJobsForProfileChange(jobs, 'claude', 'acct-work', 'claude-work', {
    action: 'rename',
    newDisplayName: 'Work Enterprise',
  });
  assert.equal(renameImpact.affectedJobs.length, 1);
  assert.equal(renameImpact.unaffectedJobCount, 1);
  assert.equal(renameImpact.blocksImmediateRetirement, false);
  assert.equal(renameImpact.affectedJobs[0].severity, 'display_label_updated_alias_stable');

  const retireImpact = identifyAffectedJobsForProfileChange(jobs, 'claude', 'acct-work', 'claude-work', {
    action: 'retire',
  });
  assert.equal(retireImpact.affectedJobs.length, 1);
  assert.equal(retireImpact.blocksImmediateRetirement, true);
  assert.equal(retireImpact.affectedJobs[0].severity, 'requires_migration_before_retire');
});

// ---------------------------------------------------------------------------
// OT-04.17 — Let users retire an account after migrating its scheduled jobs
// ---------------------------------------------------------------------------
test('OT-04.17: migrate scheduled jobs to active isolated account before retiring source account', () => {
  const profiles: AccountProfileEntry[] = [
    {
      accountId: 'acct-work',
      provider: 'claude',
      stableAlias: 'claude-work',
      displayName: 'Work',
      available: true,
      status: 'active',
    },
    {
      accountId: 'acct-personal',
      provider: 'claude',
      stableAlias: 'claude-personal',
      displayName: 'Personal',
      available: true,
      status: 'active',
    },
    {
      accountId: 'acct-grok',
      provider: 'grok',
      stableAlias: 'grok-main',
      displayName: 'Grok CLI',
      available: false,
      status: 'active',
    },
  ];
  const jobs: AccountBoundJob[] = [
    {
      jobId: 'job-w1',
      title: 'Work nightly review',
      kind: 'scheduled_task',
      provider: 'claude',
      accountId: 'acct-work',
      accountAlias: 'claude-work',
      workspaceId: 'ws-1',
    },
    {
      jobId: 'job-p1',
      title: 'Personal weekly summary',
      kind: 'scheduled_task',
      provider: 'claude',
      accountId: 'acct-personal',
      accountAlias: 'claude-personal',
      workspaceId: 'ws-1',
    },
  ];

  // Blocked without migration target.
  const noTarget = migrateJobsAndRetireAccount(profiles, jobs, 'acct-work', undefined, 5_000);
  assert.equal(noTarget.ok, false);
  if (!noTarget.ok) assert.equal(noTarget.code, 'pending_jobs_require_migration');

  // Blocked when migration target is unavailable provider.
  const badTarget = migrateJobsAndRetireAccount(profiles, jobs, 'acct-work', 'acct-grok', 5_000);
  assert.equal(badTarget.ok, false);
  if (!badTarget.ok) assert.equal(badTarget.code, 'target_unavailable');

  // Succeeds when migrating to Personal isolated account.
  const ok = migrateJobsAndRetireAccount(profiles, jobs, 'acct-work', 'acct-personal', 5_000);
  assert.equal(ok.ok, true);
  if (ok.ok) {
    assert.equal(ok.migratedJobs.length, 1);
    assert.equal(ok.jobs[0].accountId, 'acct-personal');
    assert.equal(ok.jobs[0].migratedFromAccountId, 'acct-work');
    assert.equal(ok.jobs[1].migratedFromAccountId, undefined);
    assert.equal(ok.profiles[0].status, 'retired');
    assert.equal(ok.historyPreserved, true);
  }
});

// ---------------------------------------------------------------------------
// OT-04.18 — Link native login failures to the correct isolated profile
// ---------------------------------------------------------------------------
test('OT-04.18: link native login failures strictly to the failing isolated profile and redact secrets', () => {
  const workFail = attributeNativeLoginFailure({
    failureId: 'lf-1',
    provider: 'claude',
    accountId: 'acct-work',
    accountLabel: 'Work',
    profileHomeDir: '/data/profiles/claude-work',
    cliExecutable: '/usr/local/bin/claude',
    exitCode: 1,
    rawStderr: 'Error: unauthorized token expired sk-ant-secret999',
    occurredAtMs: 9_000,
  });
  assert.equal(workFail.accountId, 'acct-work');
  assert.equal(workFail.envVarName, 'CLAUDE_CONFIG_DIR');
  assert.equal(workFail.category, 'expired_token');
  assert.doesNotMatch(workFail.sanitizedError, /sk-ant-secret999/);
  assert.match(workFail.sanitizedError, /\[REDACTED\]/);
  assert.match(workFail.remediation, /Sibling profiles stay signed in/);

  const grokFail = attributeNativeLoginFailure({
    failureId: 'lf-2',
    provider: 'grok',
    accountId: 'grok-default',
    accountLabel: 'Grok CLI',
    profileHomeDir: '/data/profiles/grok',
    cliExecutable: 'grok',
    exitCode: 127,
    rawStderr: 'grok: command not found',
    occurredAtMs: 9_100,
  });
  assert.equal(grokFail.category, 'cli_missing');
});

// ---------------------------------------------------------------------------
// OT-04.19 — Report the CLI executable actually selected by each adapter
// ---------------------------------------------------------------------------
test('OT-04.19: report the concrete CLI executable selected by each adapter including unavailable provider', () => {
  const reports: AdapterExecutableReport[] = [
    {
      provider: 'claude',
      adapterId: 'claude',
      accountId: 'acct-work',
      requestedProgram: 'claude',
      resolvedPath: '/opt/homebrew/bin/claude',
      resolutionSource: 'path_lookup',
      available: true,
    },
    {
      provider: 'codex',
      adapterId: 'codex',
      accountId: 'acct-personal',
      requestedProgram: '/Users/dev/.local/bin/codex',
      resolvedPath: '/Users/dev/.local/bin/codex',
      resolutionSource: 'explicit_absolute_path',
      available: true,
    },
    {
      provider: 'grok',
      adapterId: 'grok',
      requestedProgram: 'grok',
      resolutionSource: 'missing',
      available: false,
      error: "CLI executable 'grok' was not found in configured search paths.",
    },
  ];
  const summary = summarizeAdapterExecutables(reports);
  assert.equal(summary.availableAdapters.length, 2);
  assert.equal(summary.unavailableAdapters.length, 1);
  assert.equal(summary.byKey['claude::acct-work'].resolvedPath, '/opt/homebrew/bin/claude');
  assert.equal(summary.byKey['codex::acct-personal'].resolvedPath, '/Users/dev/.local/bin/codex');
  assert.equal(summary.byKey['grok::default'].available, false);
});

// ---------------------------------------------------------------------------
// OT-04.20 — Show which native profile settings override workspace defaults
// ---------------------------------------------------------------------------
test('OT-04.20: show which native profile settings override workspace defaults per isolated profile', () => {
  const wsDefaults = { model: 'claude-sonnet-4', effort: 'medium', access_mode: 'approval_required' };
  const workDiff = diffNativeProfileOverrides({
    workspaceId: 'ws-1',
    provider: 'claude',
    accountId: 'acct-work',
    accountLabel: 'Work',
    profileHome: '/data/profiles/claude-work',
    sourceFile: 'settings.json',
    workspaceDefaults: wsDefaults,
    nativeProfileSettings: { model: 'claude-opus-4', effort: 'medium' },
  });
  const personalDiff = diffNativeProfileOverrides({
    workspaceId: 'ws-1',
    provider: 'claude',
    accountId: 'acct-personal',
    accountLabel: 'Personal',
    profileHome: '/data/profiles/claude-personal',
    sourceFile: 'settings.json',
    workspaceDefaults: wsDefaults,
    nativeProfileSettings: { effort: 'low' },
  });

  assert.equal(workDiff.overrideCount, 1);
  assert.equal(workDiff.entries.find((e) => e.key === 'model')?.overriddenByProfile, true);
  assert.equal(workDiff.entries.find((e) => e.key === 'model')?.effectiveValue, 'claude-opus-4');
  assert.equal(personalDiff.overrideCount, 1);
  assert.equal(personalDiff.entries.find((e) => e.key === 'effort')?.effectiveValue, 'low');
  assert.equal(personalDiff.entries.find((e) => e.key === 'model')?.overriddenByProfile, false);
});

// ---------------------------------------------------------------------------
// OT-04.21 — Keep provider aliases stable when display names change
// ---------------------------------------------------------------------------
test('OT-04.21: keep provider aliases stable when display names change', () => {
  const initial: ProviderAccountAliasRecord[] = [
    {
      accountId: 'acct-work',
      provider: 'claude',
      stableAlias: 'claude-work',
      displayName: 'Work',
      previousDisplayNames: [],
      updatedAtMs: 100,
    },
    {
      accountId: 'acct-personal',
      provider: 'claude',
      stableAlias: 'claude-personal',
      displayName: 'Personal',
      previousDisplayNames: [],
      updatedAtMs: 100,
    },
  ];
  const renamed = renameAccountDisplayName(initial, 'acct-work', 'Acme Corp Engineering', 200);
  assert.equal(renamed.ok, true);
  if (renamed.ok) {
    assert.equal(renamed.aliasUnchanged, true);
    assert.equal(renamed.stableAlias, 'claude-work');
    const resolved = resolveAccountByAlias(renamed.records, 'claude-work');
    assert.equal(resolved?.displayName, 'Acme Corp Engineering');
    assert.deepEqual(resolved?.previousDisplayNames, ['Work']);
    // Sibling account remains untouched.
    assert.equal(resolveAccountByAlias(renamed.records, 'claude-personal')?.displayName, 'Personal');
  }
});

// ---------------------------------------------------------------------------
// OT-04.22 — Offer equivalent-model suggestions based on required modalities
// ---------------------------------------------------------------------------
test('OT-04.22: suggest equivalent available models matching required modalities', () => {
  const catalog: CatalogModelDescriptor[] = [
    {
      provider: 'claude',
      accountId: 'acct-work',
      modelId: 'claude-sonnet-4',
      displayName: 'Claude Sonnet 4',
      modalities: ['text', 'vision', 'code', 'tool_calling'],
      contextWindow: 200_000,
      tier: 'balanced',
      providerAvailable: true,
    },
    {
      provider: 'codex',
      accountId: 'acct-personal',
      modelId: 'gpt-5-codex',
      displayName: 'GPT-5 Codex',
      modalities: ['text', 'vision', 'code', 'tool_calling', 'reasoning'],
      contextWindow: 256_000,
      tier: 'frontier',
      providerAvailable: true,
    },
    {
      provider: 'pi',
      accountId: 'acct-local',
      modelId: 'deepseek-coder',
      displayName: 'DeepSeek Coder',
      modalities: ['text', 'code'],
      contextWindow: 65_536,
      tier: 'fast',
      providerAvailable: true,
    },
    {
      provider: 'grok',
      modelId: 'grok-3',
      displayName: 'Grok 3',
      modalities: ['text', 'vision', 'code'],
      contextWindow: 131_072,
      tier: 'balanced',
      providerAvailable: false,
    },
  ];

  const report = suggestEquivalentModels({
    requiredModalities: ['vision', 'code'],
    minContextWindow: 128_000,
    preferredTier: 'balanced',
    catalog,
  });
  assert.deepEqual(
    report.suggestions.map((s) => s.modelId),
    ['claude-sonnet-4', 'gpt-5-codex'],
  );
  assert.equal(report.disqualified.length, 2); // deepseek missing vision, grok unavailable
});

// ---------------------------------------------------------------------------
// OT-04.23 — Compare time to first useful response across configured providers
// ---------------------------------------------------------------------------
test('OT-04.23: compare time to first useful response across isolated accounts and unavailable provider', () => {
  const slots: ConfiguredProviderSlot[] = [
    { provider: 'claude', accountId: 'acct-work', label: 'Claude Work', available: true },
    { provider: 'codex', accountId: 'acct-personal', label: 'Codex Personal', available: true },
    { provider: 'grok', label: 'Grok CLI', available: false },
  ];
  const samples: FirstUsefulResponseSample[] = [
    { provider: 'claude', accountId: 'acct-work', ttfrMs: 1_100, recordedAtMs: 100, outcome: 'useful' },
    { provider: 'claude', accountId: 'acct-work', ttfrMs: 1_300, recordedAtMs: 200, outcome: 'useful' },
    { provider: 'codex', accountId: 'acct-personal', ttfrMs: 520, recordedAtMs: 100, outcome: 'useful' },
    { provider: 'codex', accountId: 'acct-personal', ttfrMs: 600, recordedAtMs: 200, outcome: 'useful' },
    { provider: 'grok', ttfrMs: 400, recordedAtMs: 50, outcome: 'useful' },
  ];

  const ranked = compareTimeToFirstUsefulResponse(slots, samples);
  assert.equal(ranked[0].accountId, 'acct-personal');
  assert.equal(ranked[0].medianMs, 520);
  assert.equal(ranked[1].accountId, 'acct-work');
  assert.equal(ranked[1].medianMs, 1_100);
  assert.equal(ranked[2].provider, 'grok');
  assert.equal(ranked[2].available, false);
});

// ---------------------------------------------------------------------------
// OT-04.24 — Trace a resumed conversation back through prior account changes
// ---------------------------------------------------------------------------
test('OT-04.24: trace resumed conversation back through prior account changes with distinct segments', () => {
  const turns: HandoffSourceTurn[] = [
    SAMPLE_TURNS[0],
    {
      turnId: 't2',
      turnNumber: 2,
      provider: 'codex',
      accountId: 'acct-personal',
      userMessages: ['Continue on Personal'],
      assistantMessage: 'Continued cleanly.',
      filesChanged: [],
      images: [],
    },
  ];
  const boundaries: AccountChangeBoundary[] = [
    {
      boundaryItemId: 'b-switch-1',
      ordinal: 10,
      beforeTurnIndex: 1,
      fromProvider: 'claude',
      fromAccountId: 'acct-work',
      toProvider: 'codex',
      toAccountId: 'acct-personal',
      fromModel: 'claude-sonnet-4',
      toModel: 'gpt-5-codex',
      turnsHandedOver: 1,
      turnsOmitted: 0,
    },
  ];
  const trace = traceResumedAccountLineage(
    'sess-resumed-7',
    'native-codex-thread-99',
    'codex',
    'acct-personal',
    'gpt-5-codex',
    turns,
    boundaries,
    { 'acct-work': 'Work', 'acct-personal': 'Personal' },
  );

  assert.equal(trace.hasAccountChanges, true);
  assert.equal(trace.resumedNativeThreadId, 'native-codex-thread-99');
  assert.equal(trace.hops.length, 1);
  assert.equal(trace.segments.length, 2);
  assert.deepEqual(trace.segments[0].turnIds, ['t1']);
  assert.deepEqual(trace.segments[1].turnIds, ['t2']);
  assert.deepEqual(trace.distinctAccounts, ['claude::acct-work', 'codex::acct-personal']);
});

// ---------------------------------------------------------------------------
// OT-04.25 — Flag when a fallback would move work to a different billing arrangement
// ---------------------------------------------------------------------------
test('OT-04.25: flag when fallback moves work across billing arrangements', () => {
  const workSub: FallbackBillingProfile = {
    provider: 'claude',
    accountId: 'acct-work',
    label: 'Work Subscription',
    billing: { kind: 'subscription', planName: 'Claude Max' },
    available: true,
  };
  const personalApi: FallbackBillingProfile = {
    provider: 'codex',
    accountId: 'acct-personal',
    label: 'Personal API',
    billing: { kind: 'api_pay_per_token', billingOrg: 'personal-payg' },
    available: true,
  };
  const unavailGrok: FallbackBillingProfile = {
    provider: 'grok',
    label: 'Grok Enterprise',
    billing: { kind: 'enterprise_contract', tenant: 'acme' },
    available: false,
  };

  const crossBilling = evaluateFallbackBilling(workSub, personalApi);
  assert.equal(crossBilling.crossesBillingBoundary, true);
  assert.equal(crossBilling.severity, 'requires_confirmation');
  assert.match(crossBilling.explanation, /API pay-per-token/);

  const sameBilling = evaluateFallbackBilling(workSub, {
    ...workSub,
    accountId: 'acct-work-2',
    label: 'Work Backup Sub',
  });
  assert.equal(sameBilling.crossesBillingBoundary, false);
  assert.equal(sameBilling.severity, 'same_billing');

  const unavailFlag = evaluateFallbackBilling(workSub, unavailGrok);
  assert.equal(unavailFlag.fallbackAvailable, false);
});

// ---------------------------------------------------------------------------
// OT-04.26 — Apply supported model or effort changes in place after adapter ack
// ---------------------------------------------------------------------------
test('OT-04.26: apply supported model/effort changes in place only after adapter acknowledges', () => {
  const baseWork: InPlaceSessionState = {
    sessionId: 'sess-work-1',
    provider: 'claude',
    accountId: 'acct-work',
    nativeThreadId: 'native-work-55',
    providerAvailable: true,
    supportsLiveModelSwitch: true,
    supportsLiveEffortSwitch: true,
    supportedModels: ['claude-sonnet-4', 'claude-opus-4'],
    supportedEfforts: ['low', 'medium', 'high'],
    activeModel: 'claude-sonnet-4',
    activeEffort: 'medium',
    processGeneration: 1,
  };

  const staged = requestInPlaceModelOrEffortChange(baseWork, 'chg-1', {
    targetModel: 'claude-opus-4',
    targetEffort: 'high',
  });
  assert.equal(staged.outcome, 'staged_awaiting_ack');
  // Not mutated before adapter ack.
  assert.equal(staged.state.activeModel, 'claude-sonnet-4');
  assert.equal(staged.state.activeEffort, 'medium');

  // Adapter acknowledges -> applied in place without respawn, preserving native thread!
  const applied = applyInPlaceAdapterAck(staged.state, {
    ack: 'accepted',
    requestId: 'chg-1',
    appliedModel: 'claude-opus-4',
    appliedEffort: 'high',
  });
  assert.equal(applied.outcome, 'applied_in_place');
  if (applied.outcome === 'applied_in_place') {
    assert.equal(applied.model, 'claude-opus-4');
    assert.equal(applied.effort, 'high');
    assert.equal(applied.processGeneration, 1);
    assert.equal(applied.nativeThreadPreserved, true);
    assert.equal(applied.state.nativeThreadId, 'native-work-55');
  }

  // Rejection rolls back cleanly without altering active model/effort.
  const staged2 = requestInPlaceModelOrEffortChange(applied.state, 'chg-2', {
    targetModel: 'claude-sonnet-4',
  });
  assert.equal(staged2.outcome, 'staged_awaiting_ack');
  const rejected = applyInPlaceAdapterAck(staged2.state, {
    ack: 'rejected',
    requestId: 'chg-2',
    reason: 'rate limit',
  });
  assert.equal(rejected.outcome, 'rolled_back_after_rejection');
  assert.equal(rejected.state.activeModel, 'claude-opus-4');

  // Unavailable provider refuses live change cleanly.
  const unavail = requestInPlaceModelOrEffortChange(
    { ...baseWork, provider: 'grok', accountId: undefined, providerAvailable: false },
    'chg-3',
    { targetEffort: 'high' },
  );
  assert.equal(unavail.outcome, 'provider_unavailable');
});
