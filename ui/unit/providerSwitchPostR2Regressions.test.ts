// Post-Round-2 regression tests for all UI-side OT-04 Codex findings:
// OT-04.04, OT-04.06, OT-04.07, OT-04.09, OT-04.13, OT-04.15, OT-04.16,
// OT-04.17, OT-04.18, OT-04.21, OT-04.22, OT-04.25.

import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import type { TurnItem } from '../src/lib/api/types.ts';
import {
  buildLiveAccountHealthReport,
  type AccountQuotaSnapshot,
  type WorkspaceAccountPinPolicy,
} from '../src/lib/providerSwitchAccounts.ts';
import { accountIsolationKey } from '../src/lib/providerSwitchHandoff.ts';
import {
  buildMultiAccountModelCatalog,
  inferModelModalities,
  suggestEquivalentModels,
} from '../src/lib/providerSwitchModels.ts';
import {
  attributeNativeLoginFailure,
  evaluateFallbackBilling,
} from '../src/lib/providerSwitchProfiles.ts';
import {
  buildAccountSwitchMenuEntries,
  commitAccountRename,
  commitAccountRetirement,
  fetchAccountChangeImpact,
  hydrateQuotaSnapshotFromServer,
  resolveAccountBillingArrangement,
} from '../src/lib/providerSwitchSettingsHelpers.ts';
import {
  buildConfirmedSwitchPromptFields,
  buildSwitchPreviewRequest,
  canConfirmSwitchPreview,
  collectSwitchableTurns,
  type SwitchPreviewResponse,
} from '../src/modules/threads/runtime/switchPreviewFlow.ts';

describe('OT-04 post-R2 UI regressions', () => {
  it('OT-04.04, OT-04.09, OT-04.13, OT-04.25: switch preview carries turn exclusions, blocks unconfirmed effort conflict, and emits confirmed transfer fields', () => {
    const items: TurnItem[] = [
      { id: 'u1', type: 'user_message', turn_id: 'turn-1', ordinal: 1, status: 'completed', text: 'Private salary notes' } as TurnItem,
      { id: 'a1', type: 'assistant_message', turn_id: 'turn-1', ordinal: 2, status: 'completed', text: 'Noted.', streaming: false } as TurnItem,
      { id: 'u2', type: 'user_message', turn_id: 'turn-2', ordinal: 3, status: 'completed', text: 'Refactor router' } as TurnItem,
    ];
    const turns = [
      { id: 'turn-1', ordinal: 1, status: 'completed' },
      { id: 'turn-2', ordinal: 2, status: 'completed' },
    ] as never;

    const options = collectSwitchableTurns(items, turns);
    assert.deepEqual(options.map((o) => o.turnId), ['turn-1', 'turn-2']);

    // Exclude turn-1 from handoff preview without mutating source items.
    const previewReq = buildSwitchPreviewRequest({
      provider: 'codex',
      account_id: 'acct-personal',
      effort: 'persistent',
      incomingText: 'Continue router work',
      excludedTurnIds: ['turn-1'],
      excludedTurnNumbers: [1],
    });
    assert.deepEqual(
      (previewReq.transfer as Record<string, unknown>).excluded_turn_ids,
      ['turn-1'],
    );
    assert.deepEqual(
      (previewReq.transfer as Record<string, unknown>).excluded_turn_numbers,
      [1],
    );
    assert.equal(items.length, 3); // Source thread history untouched!

    // Effort conflict blocks confirmation until user selects a destination-supported alternative.
    const previewWithConflict: SwitchPreviewResponse = {
      handoff: {
        source_account: { provider: 'codex', account_id: 'acct-work', label: 'Work', available: true },
        destination_account: { provider: 'codex', account_id: 'acct-personal', label: 'Personal', available: true },
        destination_model: 'gpt-3.5-turbo',
      },
      control_check: {
        outcome: 'needs_effort_confirmation',
        effort_proposal: {
          requested_effort: 'persistent',
          target_provider: 'codex',
          supported_efforts: ['low', 'medium', 'high'],
          suggested_effort: 'high',
          requires_confirmation: true,
          explanation: 'Target does not support persistent; select high.',
        },
      },
      billing_flag: {
        severity: 'warning',
        requires_warning: true,
        headline: 'Billing arrangement changes',
        detail: 'Work Enterprise -> Personal API',
      },
    };
    assert.equal(canConfirmSwitchPreview(previewWithConflict, '').allowed, false);
    assert.equal(canConfirmSwitchPreview(previewWithConflict, 'persistent').allowed, false);
    assert.equal(canConfirmSwitchPreview(previewWithConflict, 'high').allowed, true);

    const confirmedPayload = buildConfirmedSwitchPromptFields({
      excludedTurnIds: ['turn-1'],
      excludedTurnNumbers: [1],
      confirmedEffort: 'high',
    });
    assert.deepEqual(confirmedPayload, {
      excluded_turn_ids: ['turn-1'],
      excluded_turn_numbers: [1],
      confirmed_effort: 'high',
    });
  });

  it('OT-04.06 & OT-04.07: hydrates retained quota reading across probe errors and enforces workspace pins in the switch menu before arming', () => {
    const now = 1_700_000_100_000;
    // Server returns BOTH last successful reading AND a newer probe error on reload.
    const workSnap = hydrateQuotaSnapshotFromServer(
      undefined,
      {
        provider: 'codex',
        account_id: 'acct-work',
        label: 'Work',
        freshness: 'stale_after_error',
        remaining_pct: 72,
        last_successful_at_ms: now - 60_000,
        last_probe_error: 'HTTP 429 rate limited',
      },
      now,
    );
    assert.equal(workSnap.remainingPct, 72);
    assert.equal(workSnap.lastProbeError, 'HTTP 429 rate limited');

    const personalSnap = hydrateQuotaSnapshotFromServer(
      undefined,
      {
        provider: 'codex',
        account_id: 'acct-personal',
        label: 'Personal',
        freshness: 'fresh',
        remaining_pct: 94,
        last_successful_at_ms: now - 5_000,
      },
      now,
    );

    const quotaSnapshots: Record<string, AccountQuotaSnapshot> = {
      [accountIsolationKey('codex', 'acct-work')]: workSnap,
      [accountIsolationKey('codex', 'acct-personal')]: personalSnap,
    };

    // Pin ONLY acct-work in this workspace.
    const pinPolicy: WorkspaceAccountPinPolicy = {
      workspaceId: 'ws-corp',
      approvedAccountIds: ['acct-work'],
      allowDefaultCli: false,
      enforceStrict: true,
    };

    const menu = buildAccountSwitchMenuEntries({
      parent: 'codex',
      accounts: [
        { id: 'acct-work', label: 'Work' },
        { id: 'acct-personal', label: 'Personal' },
      ],
      customAccounts: [{ slug: 'codex-offline', available: false }],
      effectiveProvider: 'codex',
      effectiveAccountId: 'acct-work',
      pinPolicy,
      quotaSnapshots,
      nowMs: now,
    });

    const defEntry = menu.find((e) => e.kind === 'default')!;
    const workEntry = menu.find((e) => e.id === 'acct-work')!;
    const personalEntry = menu.find((e) => e.id === 'acct-personal')!;
    const offlineEntry = menu.find((e) => e.id === 'codex-offline')!;

    // Disallowed choices are disabled BEFORE arming!
    assert.equal(defEntry.disabled, true);
    assert.equal(personalEntry.disabled, true);
    assert.match(personalEntry.label, /Restricted by workspace policy/);
    // Allowed account stays selectable AND shows its retained 72% stale reading!
    assert.equal(workEntry.disabled, false);
    assert.match(workEntry.label, /72% left · stale/);
    // Unavailable custom provider shows Unavailable and is disabled.
    assert.equal(offlineEntry.disabled, true);
    assert.match(offlineEntry.label, /Unavailable/);
  });

  it('OT-04.15: unchecked sign-in status (signedIn=null) is represented independently and never claims sign-in required', () => {
    const unchecked = buildLiveAccountHealthReport({
      provider: 'codex',
      accountId: 'acct-work',
      label: 'Work',
      cliAvailable: true,
      cliMessage: 'CLI installed',
      signedIn: null,
      catalogModels: ['gpt-5-codex', 'gpt-4o'],
      catalogFailed: false,
    });
    assert.equal(unchecked.signIn.status, 'unchecked');
    assert.equal(unchecked.composite, 'unchecked_catalog_cached');
    assert.doesNotMatch(unchecked.summary, /sign-in required/i);

    const signedOut = buildLiveAccountHealthReport({
      provider: 'codex',
      accountId: 'acct-work',
      label: 'Work',
      cliAvailable: true,
      cliMessage: 'CLI installed',
      signedIn: false,
      catalogModels: ['gpt-5-codex'],
      catalogFailed: false,
    });
    assert.equal(signedOut.signIn.status, 'signed_out');
    assert.match(signedOut.summary, /sign-in required/i);
  });

  it('OT-04.16, OT-04.17, OT-04.21: impact posts internally tagged action, preserves account identity, and rename/retire fail loudly on server error', async () => {
    let capturedUrl = '';
    let capturedBody: unknown = null;
    const impact = await fetchAccountChangeImpact(
      'codex',
      'acct-work',
      { action: 'retire' },
      (async (url: string, body: unknown) => {
        capturedUrl = url;
        capturedBody = body;
        return {
          provider: 'codex',
          account_id: 'acct-work',
          stable_alias: 'codex-acct-work',
          affected_jobs: [
            { job_id: 'j1', title: 'Queued prompt', kind: 'queued_prompt', workspace_id: 'ws-1' },
          ],
          unaffected_job_count: 2,
        };
      }) as never,
    );
    assert.equal(capturedUrl, '/runtime-sessions/accounts/acct-work/impact');
    assert.deepEqual(capturedBody, { provider: 'codex', action: { action: 'retire' } });
    assert.equal(impact.jobs[0].provider, 'codex');
    assert.equal(impact.jobs[0].accountId, 'acct-work');

    // Rename surfaces server error instead of announcing success prematurely.
    await assert.rejects(
      () => commitAccountRename('acct-work', 'Work 2', (async () => { throw new Error('duplicate label'); }) as never),
      /duplicate label/,
    );

    // Retire posts even when targetAccountId is null and surfaces server errors.
    let retireBody: unknown = null;
    const receipt = await commitAccountRetirement(
      'acct-empty',
      null,
      (async (_url: string, body: unknown) => {
        retireBody = body;
        return { retiring_account_id: 'acct-empty', target_account_id: null, migrated_jobs: [] };
      }) as never,
    );
    assert.deepEqual(retireBody, { target_account_id: null });
    assert.equal(receipt.migrated_jobs.length, 0);
  });

  it('OT-04.18: native login failure is attributed strictly to the launching profile ID with secrets scrubbed', () => {
    const rec = attributeNativeLoginFailure({
      failureId: 'f-work',
      provider: 'codex',
      accountId: 'acct-work',
      accountLabel: 'Work',
      profileHomeDir: 'codex/acct-work',
      cliExecutable: '/usr/local/bin/codex',
      rawStderr: 'Error: Authorization: Bearer sk-live-secret-123456 expired',
      occurredAtMs: 1_700_000_000_000,
    });
    assert.equal(rec.accountId, 'acct-work');
    assert.doesNotMatch(rec.sanitizedError, /sk-live-secret/);
  });

  it('OT-04.22: deepseek-r1 is classified as text-only (no vision) and multi-account catalog shortlists sibling account alternatives', () => {
    const r1Mods = inferModelModalities('codex', 'deepseek-r1');
    assert.equal(r1Mods.includes('vision'), false);
    assert.equal(r1Mods.includes('code'), true);

    const catalog = buildMultiAccountModelCatalog({
      providers: ['codex', 'claude'],
      accounts: [
        { id: 'acct-work', provider: 'codex', label: 'Work' },
        { id: 'acct-personal', provider: 'claude', label: 'Personal Claude' },
      ],
      providerModels: {
        codex: [{ id: 'deepseek-r1', label: 'DeepSeek R1' }],
        claude: [{ id: 'claude-sonnet-4', label: 'Claude Sonnet 4' }],
      },
      isProviderAvailable: () => true,
    });
    const report = suggestEquivalentModels({
      requiredModalities: ['vision', 'code'],
      minContextWindow: 32_000,
      preferredTier: 'balanced',
      catalog,
    });
    assert.equal(report.suggestions.some((s) => s.modelId === 'deepseek-r1'), false);
    assert.equal(report.suggestions.some((s) => s.accountId === 'acct-personal' && s.modelId === 'claude-sonnet-4'), true);
    assert.equal(report.disqualified.some((d) => d.modelId === 'deepseek-r1'), true);
  });

  it('OT-04.25: same-provider differently billed accounts resolve distinct billing arrangements and warn before dispatch', () => {
    const workBilling = resolveAccountBillingArrangement({
      provider: 'codex',
      accountId: 'acct-work',
      label: 'Work Enterprise',
      billingByKey: {},
      primaryProvider: 'codex',
      providerLabel: 'Codex',
    });
    const apiBilling = resolveAccountBillingArrangement({
      provider: 'codex',
      accountId: 'acct-api',
      label: 'Personal API Key',
      billingByKey: {},
      primaryProvider: 'codex',
      providerLabel: 'Codex',
    });
    assert.notEqual(workBilling.kind, apiBilling.kind);
    const flag = evaluateFallbackBilling(
      { provider: 'codex', accountId: 'acct-work', label: 'Work Enterprise', billing: workBilling, available: true },
      { provider: 'codex', accountId: 'acct-api', label: 'Personal API Key', billing: apiBilling, available: true },
    );
    assert.equal(flag.crossesBillingBoundary, true);
    assert.equal(flag.severity, 'requires_confirmation');
  });
});
