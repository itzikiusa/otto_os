import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

import {
  buildLiveAccountHealthReport,
  compareAccountQuotas,
  evaluateWorkspaceAccountPin,
  recordQuotaProbe,
  type AccountQuotaSnapshot,
} from '../src/lib/providerSwitchAccounts.ts';
import {
  confirmEffortMapping,
  proposeEffortMapping,
  suggestEquivalentModels,
  type CatalogModelDescriptor,
} from '../src/lib/providerSwitchModels.ts';
import {
  attributeNativeLoginFailure,
  diffNativeProfileOverrides,
  evaluateFallbackBilling,
  renameAccountDisplayName,
  resolveAccountByAlias,
  summarizeAdapterExecutables,
} from '../src/lib/providerSwitchProfiles.ts';

const AGENT_ACCOUNTS_PATH = resolve(
  import.meta.dirname,
  '../src/modules/settings/AgentAccounts.svelte',
);
const AGENT_ACCOUNTS_GOV_PATH = resolve(
  import.meta.dirname,
  '../src/modules/settings/AgentAccountsGovernance.svelte',
);

test('AgentAccounts.svelte wires both providerSwitchAccounts and providerSwitchModels with no hidden signedOut catalog branch', () => {
  const src = readFileSync(AGENT_ACCOUNTS_PATH, 'utf8');
  const govSrc = readFileSync(AGENT_ACCOUNTS_GOV_PATH, 'utf8');
  const combined = `${src}\n${govSrc}`;
  assert.match(src, /from '\.\.\/\.\.\/lib\/providerSwitchAccounts'/);
  assert.match(src, /from '\.\.\/\.\.\/lib\/providerSwitchModels'/);
  assert.match(src, /from '\.\.\/\.\.\/lib\/providerSwitchProfiles'/);
  assert.match(src, /AgentAccountsGovernance/);
  assert.match(src, /buildLiveAccountHealthReport/);
  assert.match(src, /compareAccountQuotas/);
  assert.match(src, /evaluateWorkspaceAccountPin/);
  assert.match(src, /suggestEquivalentModels/);
  assert.match(src, /proposeEffortMapping/);
  assert.match(src, /confirmEffortMapping/);
  assert.match(src, /evaluateFallbackBilling/);
  assert.match(src, /diffNativeProfileOverrides/);
  assert.match(src, /attributeNativeLoginFailure/);
  assert.match(src, /summarizeAdapterExecutables/);
  assert.match(src, /\/runtime-sessions\/providers\/latency/);
  assert.match(src, /fetchAccountChangeImpact/);
  assert.match(govSrc, /equivalentReport\.suggestions\.slice/);

  // OT-04.15 regression guard: signedIn === false MUST NOT hide the catalog branch!
  assert.doesNotMatch(combined, /\{#if\s+signedIn\s*===\s*false\}/);

  // Design guideline guards: zero hex colors in <style>, zero native dialogs.
  for (const s of [src, govSrc]) {
    const styleMatch = s.match(/<style>([\s\S]*?)<\/style>/);
    assert.ok(styleMatch, 'expected <style> block');
    assert.doesNotMatch(styleMatch[1], /#[0-9a-fA-F]{3,8}\b/);
    assert.doesNotMatch(s, /\b(alert|confirm|prompt)\s*\(/);
  }
});

test('OT-04.15: buildLiveAccountHealthReport surfaces signed_out_catalog_cached, signed_in_catalog_unavailable, and provider_unavailable independently', () => {
  const signedOutCached = buildLiveAccountHealthReport({
    provider: 'codex',
    accountId: 'acct-work',
    label: 'Work',
    cliAvailable: true,
    cliMessage: 'CLI installed',
    signedIn: false,
    catalogModels: ['gpt-5.4', 'gpt-5-codex'],
    catalogFailed: false,
  });
  assert.equal(signedOutCached.composite, 'signed_out_catalog_cached');
  assert.equal(signedOutCached.signIn.status, 'signed_out');
  assert.equal(signedOutCached.catalog.status, 'available');
  assert.deepEqual(signedOutCached.catalog.models, ['gpt-5.4', 'gpt-5-codex']);

  const signedInCatalogFailed = buildLiveAccountHealthReport({
    provider: 'codex',
    accountId: 'acct-work',
    label: 'Work',
    cliAvailable: true,
    cliMessage: 'CLI installed',
    signedIn: true,
    catalogModels: [],
    catalogFailed: true,
  });
  assert.equal(signedInCatalogFailed.composite, 'signed_in_catalog_unavailable');
  assert.equal(signedInCatalogFailed.signIn.status, 'signed_in');
  assert.equal(signedInCatalogFailed.catalog.status, 'fetch_error');

  const cliMissing = buildLiveAccountHealthReport({
    provider: 'grok',
    label: 'Grok',
    cliAvailable: false,
    cliMessage: 'grok CLI not found on PATH',
    signedIn: null,
    catalogModels: [],
    catalogFailed: false,
  });
  assert.equal(cliMissing.composite, 'provider_unavailable');
  assert.equal(cliMissing.signIn.status, 'provider_unavailable');
  assert.equal(cliMissing.catalog.status, 'provider_unavailable');
});

test('OT-04.06, OT-04.07, OT-04.09, OT-04.22, OT-04.25 live UI helper wiring', () => {
  // Quotas: Work 40%, Personal 85% then transient error keeps 85% stale, Grok unavailable.
  const work = recordQuotaProbe(
    { provider: 'claude', accountId: 'acct-work', label: 'Work', providerAvailable: true },
    1_000,
    { ok: true, remainingPct: 40, usedUnits: 60, limitUnits: 100 },
  );
  let personal: AccountQuotaSnapshot = recordQuotaProbe(
    { provider: 'claude', accountId: 'acct-personal', label: 'Personal', providerAvailable: true },
    1_000,
    { ok: true, remainingPct: 85, usedUnits: 15, limitUnits: 100 },
  );
  personal = recordQuotaProbe(personal, 2_000, { ok: false, error: 'HTTP 429 rate limited' });
  const grok: AccountQuotaSnapshot = {
    provider: 'grok',
    label: 'Grok',
    providerAvailable: false,
  };
  const ranked = compareAccountQuotas([work, personal, grok], 2_000);
  assert.equal(ranked[0].accountId, 'acct-personal');
  assert.equal(ranked[0].remainingPct, 85);
  assert.equal(ranked[0].freshness, 'stale');
  assert.equal(ranked[1].accountId, 'acct-work');
  assert.equal(ranked[1].freshness, 'fresh');
  assert.equal(ranked[2].freshness, 'provider_unavailable');

  // Workspace pins: strict blocks Personal.
  const policy = {
    workspaceId: 'ws-prod',
    approvedAccountIds: ['acct-work'],
    allowDefaultCli: false,
    enforceStrict: true,
  };
  assert.equal(
    evaluateWorkspaceAccountPin(policy, 'claude', 'acct-work', 'Work', true).selectable,
    true,
  );
  assert.equal(
    evaluateWorkspaceAccountPin(policy, 'claude', 'acct-personal', 'Personal', true).verdict,
    'unapproved_blocked',
  );

  // Effort negotiation + confirmation.
  const prop = proposeEffortMapping({
    requestedEffort: 'persistent',
    targetProvider: 'claude',
    supportedEfforts: ['low', 'medium', 'high', 'xhigh'],
    providerAvailable: true,
  });
  assert.equal(prop.status, 'needs_confirmation');
  if (prop.status === 'needs_confirmation') {
    const confirmed = confirmEffortMapping(prop.proposal, 'high');
    assert.equal(confirmed.ok, true);
    const bad = confirmEffortMapping(prop.proposal, 'ultra');
    assert.equal(bad.ok, false);
  }

  // Equivalent models for vision + code exclude text-only and unavailable candidates.
  const catalog: CatalogModelDescriptor[] = [
    {
      provider: 'claude',
      accountId: 'acct-work',
      modelId: 'claude-sonnet-4',
      displayName: 'Claude Sonnet 4',
      modalities: ['text', 'code', 'vision', 'reasoning'],
      contextWindow: 200_000,
      tier: 'balanced',
      providerAvailable: true,
    },
    {
      provider: 'codex',
      accountId: 'acct-work',
      modelId: 'codestral-text',
      displayName: 'Codestral',
      modalities: ['text', 'code'],
      contextWindow: 128_000,
      tier: 'balanced',
      providerAvailable: true,
    },
    {
      provider: 'grok',
      modelId: 'grok-vision',
      displayName: 'Grok Vision',
      modalities: ['text', 'code', 'vision'],
      contextWindow: 128_000,
      tier: 'balanced',
      providerAvailable: false,
    },
  ];
  const eq = suggestEquivalentModels({
    requiredModalities: ['vision', 'code'],
    minContextWindow: 64_000,
    preferredTier: 'balanced',
    catalog,
  });
  assert.equal(eq.suggestions.length, 1);
  assert.equal(eq.suggestions[0].modelId, 'claude-sonnet-4');
  assert.equal(eq.disqualified.length, 2);

  // Fallback billing boundary check: subscription -> API pay-per-token requires confirmation.
  const billing = evaluateFallbackBilling(
    {
      provider: 'claude',
      accountId: 'acct-work',
      label: 'Work',
      billing: { kind: 'subscription', planName: 'Claude Max' },
      available: true,
    },
    {
      provider: 'codex',
      label: 'Codex API',
      billing: { kind: 'api_pay_per_token', billingOrg: 'acme-api' },
      available: true,
    },
  );
  assert.equal(billing.crossesBillingBoundary, true);
  assert.equal(billing.severity, 'requires_confirmation');
});

test('OT-04.18, OT-04.19, OT-04.20, OT-04.21 profile isolation, redaction, overrides, and stable aliases', () => {
  const fail = attributeNativeLoginFailure({
    failureId: 'f1',
    provider: 'claude',
    accountId: 'acct-work',
    accountLabel: 'Work',
    profileHomeDir: '/profiles/work',
    cliExecutable: '/usr/local/bin/claude',
    rawStderr: 'unauthorized token=secret-value sk-ant-12345',
    occurredAtMs: 5_000,
  });
  assert.equal(fail.accountId, 'acct-work');
  assert.equal(fail.sanitizedError.includes('secret-value'), false);
  assert.equal(fail.sanitizedError.includes('sk-ant-12345'), false);

  const execs = summarizeAdapterExecutables([
    {
      provider: 'claude',
      adapterId: 'claude-custom',
      accountId: 'acct-work',
      requestedProgram: '/opt/custom/claude',
      resolvedPath: '/opt/custom/claude',
      resolutionSource: 'explicit_absolute_path',
      available: true,
    },
    {
      provider: 'grok',
      adapterId: 'grok',
      requestedProgram: 'grok',
      resolutionSource: 'missing',
      available: false,
      error: 'not found',
    },
  ]);
  assert.equal(execs.availableAdapters.length, 1);
  assert.equal(execs.unavailableAdapters.length, 1);

  const diffWork = diffNativeProfileOverrides({
    workspaceId: 'ws-1',
    provider: 'claude',
    accountId: 'acct-work',
    accountLabel: 'Work',
    profileHome: '/profiles/work',
    sourceFile: '/profiles/work/settings.json',
    workspaceDefaults: { model: 'sonnet', effort: 'medium' },
    nativeProfileSettings: { model: 'opus' },
  });
  assert.equal(diffWork.overrideCount, 1);
  const diffPersonal = diffNativeProfileOverrides({
    workspaceId: 'ws-1',
    provider: 'claude',
    accountId: 'acct-personal',
    accountLabel: 'Personal',
    profileHome: '/profiles/personal',
    sourceFile: '/profiles/personal/settings.json',
    workspaceDefaults: { model: 'sonnet', effort: 'medium' },
    nativeProfileSettings: {},
  });
  assert.equal(diffPersonal.overrideCount, 0);

  const renamed = renameAccountDisplayName(
    [
      {
        accountId: 'acct-work',
        provider: 'claude',
        stableAlias: 'claude-work',
        displayName: 'Work',
        previousDisplayNames: [],
        updatedAtMs: 1_000,
      },
    ],
    'acct-work',
    'Work EMEA',
    2_000,
  );
  assert.equal(renamed.ok, true);
  if (renamed.ok) {
    assert.equal(renamed.aliasUnchanged, true);
    const resolved = resolveAccountByAlias(renamed.records, 'claude-work');
    assert.equal(resolved?.displayName, 'Work EMEA');
  }
});
