<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { formatDateTime } from '../../lib/intlCache';
  import { onDestroy } from 'svelte';
  import AccountPicker from '../../lib/components/AccountPicker.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { formatEffortLabel, pickerEfforts } from '../../lib/providerModels';
  import { agentProviders, defaultAgentProvider, harnessLabel, providerReadiness, runtimeBaselineCaps } from '../../lib/providers';
  import {
    buildLiveAccountHealthReport,
    compareAccountQuotas,
    evaluateWorkspaceAccountPin,
    identifyAffectedJobsForProfileChange,
    type AccountBoundJob,
    type AccountQuotaSnapshot,
    type WorkspaceAccountPinPolicy,
  } from '../../lib/providerSwitchAccounts';
  import {
    commitAccountRename,
    commitAccountRetirement,
    fetchAccountChangeImpact,
    fetchRetainedAccountQuotas,
    resolveAccountBillingArrangement,
  } from '../../lib/providerSwitchSettingsHelpers';
  import {
    buildMultiAccountModelCatalog,
    compareTimeToFirstUsefulResponse,
    confirmEffortMapping,
    proposeEffortMapping,
    suggestEquivalentModels,
    type ConfiguredProviderSlot,
    type FirstUsefulResponseSample,
    type ModelModality,
  } from '../../lib/providerSwitchModels';
  import {
    attributeNativeLoginFailure,
    diffNativeProfileOverrides,
    evaluateFallbackBilling,
    resolveAccountByAlias,
    summarizeAdapterExecutables,
    type BillingArrangement,
    type FallbackBillingProfile,
    type ProviderAccountAliasRecord,
  } from '../../lib/providerSwitchProfiles';
  import { accountIsolationKey } from '../../lib/providerSwitchHandoff';
  import { api } from '../../lib/api/client';
  import { rel } from '../../lib/stores/now.svelte';
  import { AccountDiagnostics } from './accountDiagnostics.svelte';
  import { accountDelivery } from './accountDelivery.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { accountCatalog, providerAccounts, refreshProviderAccounts } from '../../lib/stores/providerAccounts.svelte';
  import { ws, SCRATCH_WORKSPACE_ID } from '../../lib/stores/workspace.svelte';
  import { sectionLabel } from './sections';
  import SectionIntro from './SectionIntro.svelte';
  import SettingsGroup from './SettingsGroup.svelte';
  import AgentAccountsGovernance from './AgentAccountsGovernance.svelte';

  const providers = $derived([...new Set([...agentProviders(), 'codex', 'claude'])]);
  let provider = $state(defaultAgentProvider());
  let account = $state('');
  const tool = $derived(providerReadiness(provider));
  const caps = $derived(runtimeBaselineCaps(provider, auth.meta));
  const features = $derived([caps?.steer && 'Steering', caps?.images && 'Images', caps?.files && 'PDFs', caps?.plan && 'Plan mode'].filter(Boolean));
  const profile = $derived(provider === 'codex' ? account : '');
  const catalog = accountCatalog(() => profile);
  let signedIn = $state<boolean | null>(null);
  let fetched = $state.raw<Record<string, { fetched_at?: string; stale?: boolean }> | null>(null);
  let failed = $state(false);
  let datesSeq = 0;
  let datesAbort: AbortController | null = null;
  let destroyed = false;

  const diagnostics = new AccountDiagnostics();
  let pinSaving = $state(false);
  // OT-04.16, OT-04.17, OT-04.21: Aliases, impact preview, rename & retirement state.
  let aliasRecords = $state.raw<ProviderAccountAliasRecord[]>([]);
  let renameDraft = $state('');
  let renameFeedback = $state('');
  let retireTargetId = $state('');
  let retireFeedback = $state('');
  let knownJobs = $state.raw<AccountBoundJob[]>([]);
  let daemonUnaffectedJobCount = $state<number | null>(null);
  let impactError = $state('');
  let impactReloadSeq = $state(0);
  // OT-04.09 & OT-04.22 & OT-04.23 & OT-04.25: Models, effort negotiation, latency & billing.
  let selectedModalities = $state<ModelModality[]>(['vision', 'code']);
  let probeEffort = $state('persistent');
  let confirmedEffortChoice = $state('');
  let fallbackProvider = $state('codex');
  let fallbackAccountId = $state('');
  let billingByKey = $state.raw<Record<string, BillingArrangement>>({});
  let retainedQuotas = $state.raw<Record<string, AccountQuotaSnapshot>>({});
  let loginRetryBusy = $state(false);
  let latencySamples = $state.raw<FirstUsefulResponseSample[]>([]);
  let daemonLatencyRows = $state.raw<Array<{
    isolationKey: string;
    provider: string;
    accountId?: string;
    label: string;
    available: boolean;
    usefulSampleCount: number;
    errorSampleCount: number;
    medianMs?: number;
  }>>([]);

  onDestroy(() => {
    destroyed = true;
    datesSeq++;
    datesAbort?.abort();
    datesAbort = null;
  });

  async function loadDates(): Promise<void> {
    const seq = ++datesSeq;
    datesAbort?.abort();
    const ctl = typeof AbortController !== 'undefined' ? new AbortController() : null;
    datesAbort = ctl;
    failed = false;
    try {
      const dates = await api.get<{ providers: NonNullable<typeof fetched> }>('/providers/models', ctl?.signal);
      if (destroyed || seq !== datesSeq || ctl?.signal.aborted) return;
      fetched = dates.providers;
    } catch {
      if (!destroyed && seq === datesSeq && !ctl?.signal.aborted) failed = true;
    } finally {
      if (datesAbort === ctl) datesAbort = null;
    }
  }

  $effect(() => { void loadDates(); });
  async function loadRetainedQuotas(active: () => boolean): Promise<void> {
    try {
      const next = await fetchRetainedAccountQuotas(retainedQuotas, (p) => api.get(p));
      if (active()) retainedQuotas = next;
    } catch { /* preserve last successful readings */ }
  }
  $effect(() => {
    const wsId = ws.currentId ?? SCRATCH_WORKSPACE_ID;
    let active = true;
    void diagnostics.loadGovernance(wsId, () => active);
    void loadRetainedQuotas(() => active);
    return () => { active = false; };
  });
  $effect(() => {
    const wsId = ws.currentId ?? SCRATCH_WORKSPACE_ID;
    let active = true;
    void diagnostics.loadAccountDiff(wsId, provider, account, () => active);
    return () => { active = false; };
  });
  // OT-04.23: Load real daemon-recorded time-to-first-useful-response metrics.
  $effect(() => {
    let active = true;
    void (async () => {
      try {
        const rows = await api.get<Array<{
          isolation_key: string;
          provider: string;
          account_id?: string;
          label: string;
          available: boolean;
          useful_sample_count: number;
          error_sample_count: number;
          median_ms?: number;
        }>>('/runtime-sessions/providers/latency');
        if (active && Array.isArray(rows)) {
          daemonLatencyRows = rows.map((r) => ({
            isolationKey: r.isolation_key,
            provider: r.provider,
            accountId: r.account_id,
            label: r.label,
            available: r.available,
            usefulSampleCount: r.useful_sample_count,
            errorSampleCount: r.error_sample_count,
            medianMs: r.median_ms,
          }));
        }
      } catch {
        // Retain local latency fallback when endpoint is unavailable.
      }
    })();
    return () => { active = false; };
  });
  $effect(() => {
    const prov = provider;
    const acct = account;
    void impactReloadSeq;
    if (!acct) { knownJobs = []; daemonUnaffectedJobCount = null; impactError = ''; return; }
    let active = true;
    impactError = '';
    void fetchAccountChangeImpact(prov, acct, { action: 'retire' }, (p, b) => api.post(p, b))
      .then((res) => { if (active) { knownJobs = res.jobs; daemonUnaffectedJobCount = res.unaffectedCount; } })
      .catch((e) => {
        if (active) {
          knownJobs = []; daemonUnaffectedJobCount = null;
          impactError = e instanceof Error ? e.message : 'Couldn’t load affected jobs for this account.';
        }
      });
    return () => { active = false; };
  });

  const allAccounts = $derived(providerAccounts());
  const providerAccountsForSelected = $derived(
    allAccounts.filter((a) => a.provider === provider),
  );
  const selectedAccountRow = $derived(
    providerAccountsForSelected.find((a) => a.id === account),
  );
  const selectedLabel = $derived(
    selectedAccountRow?.label ?? (account || `${harnessLabel(provider)} (Default)`),
  );
  const selectedKey = $derived(accountIsolationKey(provider, account || undefined));

  // Keep alias records synced with known accounts.
  $effect(() => {
    const existingById = new Map(aliasRecords.map((r) => [r.accountId, r]));
    const next: ProviderAccountAliasRecord[] = allAccounts.map((a) => {
      const prev = existingById.get(a.id);
      if (prev) return prev;
      return {
        accountId: a.id,
        provider: a.provider,
        stableAlias: `${a.provider}-${a.id}`,
        displayName: a.label,
        previousDisplayNames: [],
        updatedAtMs: Date.now(),
      };
    });
    if (next.length !== aliasRecords.length) {
      aliasRecords = next;
    }
  });

  const models = $derived(catalog.meta?.provider_models?.[provider] ?? []);
  const delivery = accountDelivery(() => provider, () => account, () => !!caps?.steer);
  const connected = $derived(delivery.connected);

  // OT-04.15: Independent sign-in vs model catalog health report (NEVER hides catalog when signedOut).
  const healthReport = $derived(
    buildLiveAccountHealthReport({
      provider,
      accountId: account || undefined,
      label: selectedLabel,
      cliAvailable: !tool.checked || tool.available,
      cliMessage: tool.message,
      signedIn,
      catalogModels: models.map((m) => m.id),
      catalogFailed: catalog.failed,
      catalogStale: Boolean(fetched?.[provider]?.stale),
    }),
  );

  // OT-04.06: Ranked quota comparison preserving last successful readings across reloads.
  const quotaRows = $derived(
    compareAccountQuotas(
      Object.values({ ...diagnostics.quotaSnapshots, ...retainedQuotas }),
      Date.now(),
    ),
  );

  // OT-04.07: Workspace account pin decision for currently selected account.
  const pinDecision = $derived(
    evaluateWorkspaceAccountPin(
      diagnostics.workspacePinPolicy,
      provider,
      account || undefined,
      selectedLabel,
      !tool.checked || tool.available,
    ),
  );

  // OT-04.18: Failure diagnostic strictly scoped to the selected isolated account.
  const selectedLoginFailure = $derived(diagnostics.loginFailures[selectedKey]);

  // OT-04.19: Concrete CLI executable summary.
  const executableSummary = $derived(summarizeAdapterExecutables(diagnostics.adapterExecutables));
  const selectedExecutable = $derived(
    executableSummary.byKey[selectedKey] ??
      executableSummary.byKey[accountIsolationKey(provider, undefined)],
  );

  // OT-04.20: Native profile vs workspace default settings override diff.
  const overrideReport = $derived(
    account
      ? diffNativeProfileOverrides({
          workspaceId: ws.currentId ?? SCRATCH_WORKSPACE_ID,
          provider,
          accountId: account,
          accountLabel: selectedLabel,
          profileHome: `${provider}/${account}`,
          sourceFile: diagnostics.profileSourceFile || `${provider}/${account}/settings.json`,
          workspaceDefaults: diagnostics.workspaceDefaults,
          nativeProfileSettings: diagnostics.profileSettings,
        })
      : null,
  );

  // OT-04.16: Affected-job impact preview for renaming/retiring the selected account.
  const retireImpact = $derived.by(() => {
    if (!account) return null;
    const report = identifyAffectedJobsForProfileChange(
      knownJobs,
      provider,
      account,
      aliasRecords.find((r) => r.accountId === account)?.stableAlias ?? account,
      { action: 'retire' },
    );
    return daemonUnaffectedJobCount !== null
      ? { ...report, unaffectedJobCount: daemonUnaffectedJobCount }
      : report;
  });

  // OT-04.22: Equivalent model suggestions matching selected task modalities
  // across ALL configured providers and sibling named accounts (with accurate
  // text-only vs vision classification matching handoff.rs).
  const equivalentReport = $derived.by(() => {
    const providerModelsMap: Record<string, readonly { id: string; label?: string }[]> = {
      ...(auth.meta?.provider_models ?? {}),
      ...(catalog.meta?.provider_models ?? {}),
    };
    const descriptors = buildMultiAccountModelCatalog({
      providers,
      accounts: allAccounts,
      providerModels: providerModelsMap,
      isProviderAvailable: (p) => {
        const r = providerReadiness(p);
        return !r.checked || r.available;
      },
    });
    return suggestEquivalentModels({
      requiredModalities: selectedModalities,
      minContextWindow: 32_000,
      preferredTier: 'balanced',
      catalog: descriptors,
    });
  });

  // OT-04.09: Effort negotiation preview for the selected provider/model.
  const effortNegotiation = $derived(
    proposeEffortMapping({
      requestedEffort: probeEffort,
      targetProvider: provider,
      targetAccountId: account || undefined,
      supportedEfforts: caps?.efforts ?? [],
      providerAvailable: !tool.checked || tool.available,
    }),
  );

  // OT-04.23: Latency comparison across configured providers/accounts (live daemon metrics + local fallback).
  const latencySummary = $derived.by(() => {
    if (daemonLatencyRows.length > 0) {
      return daemonLatencyRows;
    }
    const slots: ConfiguredProviderSlot[] = providers.map((p) => {
      const r = providerReadiness(p);
      return {
        provider: p,
        label: harnessLabel(p),
        available: !r.checked || r.available,
      };
    });
    return compareTimeToFirstUsefulResponse(slots, latencySamples);
  });

  const billingFlag = $derived.by(() => {
    const primary: FallbackBillingProfile = {
      provider, accountId: account || undefined, label: selectedLabel,
      billing: resolveAccountBillingArrangement({ provider, accountId: account || undefined, label: selectedLabel, billingByKey, primaryProvider: provider, providerLabel: harnessLabel(provider) }),
      available: !tool.checked || tool.available,
    };
    const fbAcct = fallbackAccountId
      ? allAccounts.find((a) => a.id === fallbackAccountId)
      : fallbackProvider === provider ? providerAccountsForSelected.find((a) => a.id !== account) : undefined;
    const fbLabel = fbAcct?.label ?? harnessLabel(fallbackProvider);
    const fbReady = providerReadiness(fallbackProvider);
    const fallback: FallbackBillingProfile = {
      provider: fallbackProvider, accountId: fbAcct?.id, label: fbLabel,
      billing: resolveAccountBillingArrangement({ provider: fallbackProvider, accountId: fbAcct?.id, label: fbLabel, billingByKey, primaryProvider: provider, providerLabel: harnessLabel(fallbackProvider) }),
      available: !fbReady.checked || fbReady.available,
    };
    return evaluateFallbackBilling(primary, fallback);
  });

  function chooseAccount(id: string): void {
    account = id;
    signedIn = null;
    renameFeedback = '';
    retireFeedback = '';
    const row = allAccounts.find((a) => a.id === id);
    renameDraft = row?.label ?? '';
    refreshProviderAccounts();
  }

  function checked(id: string, ok: boolean, detail?: string): void {
    // OT-04.18: ALWAYS record native login / check outcomes against the
    // launching `id` even if the user switched selection to another profile!
    const launchingRow = allAccounts.find((a) => a.id === id);
    const launchingProvider = launchingRow?.provider ?? provider;
    const launchingLabel = launchingRow?.label ?? (id || selectedLabel);
    if (id === account) {
      signedIn = ok;
    }
    const key = accountIsolationKey(launchingProvider, id || undefined);
    if (ok) {
      const next = { ...diagnostics.loginFailures };
      delete next[key];
      diagnostics.loginFailures = next;
      if (id === account && profile) catalog.retry();
      // OT-04.06: Feed successful probe into the daemon quota store so the
      // switch menu displays fresh readings.
      void api.post('/runtime-sessions/accounts/quotas/probe', {
        provider: launchingProvider,
        account_id: id || null,
        label: launchingLabel,
        provider_available: true,
        remaining_pct: retainedQuotas[key]?.remainingPct ?? 100,
        used_units: retainedQuotas[key]?.usedUnits ?? 0,
        limit_units: retainedQuotas[key]?.limitUnits ?? 100,
      }).then(() => loadRetainedQuotas(() => !destroyed)).catch(() => {});
    } else if (id) {
      const rawErr = detail || 'Sign-in check reported unauthenticated or expired session.';
      const cliExec = selectedExecutable?.resolvedPath ?? launchingProvider;
      const homeDir = `${launchingProvider}/${id}`;
      // OT-04.18: Bind failed sign-in strictly to the launching account ID
      // and persist sanitized diagnostics to the daemon.
      diagnostics.loginFailures = {
        ...diagnostics.loginFailures,
        [key]: attributeNativeLoginFailure({
          failureId: `check-${id}-${Date.now()}`,
          provider: launchingProvider,
          accountId: id,
          accountLabel: launchingLabel,
          profileHomeDir: homeDir,
          cliExecutable: cliExec,
          rawStderr: rawErr,
          occurredAtMs: Date.now(),
        }),
      };
      void api.post(`/runtime-sessions/accounts/${encodeURIComponent(id)}/login-failure`, {
        provider: launchingProvider,
        account_label: launchingLabel,
        profile_home_dir: homeDir,
        cli_executable: cliExec,
        raw_stderr: rawErr,
      }).catch(() => {});
    }
  }

  async function retryFailedLogin(failure: import('../../lib/providerSwitchProfiles').NativeLoginFailureRecord): Promise<void> {
    if (loginRetryBusy) return;
    loginRetryBusy = true;
    try {
      const res = await api.post<{ signed_in?: boolean; authenticated?: boolean; detail?: string }>(
        `/provider-accounts/${encodeURIComponent(failure.accountId)}/check`,
        {},
      );
      const ok = Boolean(res?.signed_in ?? res?.authenticated);
      checked(failure.accountId, ok, res?.detail);
    } catch (e) {
      checked(failure.accountId, false, e instanceof Error ? e.message : 'Sign-in retry failed.');
    } finally {
      loginRetryBusy = false;
    }
  }

  async function toggleWorkspacePin(): Promise<void> {
    if (!account || pinSaving) return;
    pinSaving = true;
    const wsId = ws.currentId ?? SCRATCH_WORKSPACE_ID;
    const already = diagnostics.workspacePinPolicy.approvedAccountIds.includes(account);
    const approved = already
      ? diagnostics.workspacePinPolicy.approvedAccountIds.filter((x) => x !== account)
      : [...diagnostics.workspacePinPolicy.approvedAccountIds, account];
    const nextPolicy: WorkspaceAccountPinPolicy = {
      workspaceId: wsId,
      approvedAccountIds: approved,
      allowDefaultCli: approved.length === 0,
      enforceStrict: approved.length > 0,
    };
    diagnostics.workspacePinPolicy = nextPolicy;
    try {
      await api.put(`/workspaces/${encodeURIComponent(wsId)}/runtime-sessions/account-pins`, {
        workspace_id: nextPolicy.workspaceId,
        approved_account_ids: nextPolicy.approvedAccountIds,
        allow_default_cli: nextPolicy.allowDefaultCli,
        enforce_strict: nextPolicy.enforceStrict,
      });
    } finally {
      pinSaving = false;
    }
  }

  async function applyRename(): Promise<void> {
    if (!account) return;
    const targetAccountId = account;
    renameFeedback = 'Saving new name…';
    try {
      const res = await commitAccountRename(targetAccountId, renameDraft, (p, b) => api.post(p, b));
      aliasRecords = aliasRecords.map((r) =>
        r.accountId === targetAccountId
          ? { ...r, stableAlias: res.stable_alias, displayName: res.new_display_name, previousDisplayNames: [...r.previousDisplayNames, r.displayName], updatedAtMs: Date.now() }
          : r,
      );
      const resolved = resolveAccountByAlias(aliasRecords, res.stable_alias);
      renameFeedback = `Renamed to "${resolved?.displayName ?? res.new_display_name}" (stable alias ${res.stable_alias} unchanged).`;
      refreshProviderAccounts();
    } catch (e) {
      renameFeedback = `Rename failed: ${e instanceof Error ? e.message : 'Server rejected rename.'}`;
    }
  }

  async function applyRetire(): Promise<void> {
    if (!account) return;
    const retiringLabel = selectedLabel;
    retireFeedback = 'Retiring account…';
    try {
      const receipt = await commitAccountRetirement(account, retireTargetId.trim() || null, (p, b) => api.post(p, b));
      retireFeedback = `Retired "${retiringLabel}" and migrated ${receipt.migrated_jobs?.length ?? 0} job(s) while preserving history.`;
      impactReloadSeq++;
      refreshProviderAccounts();
    } catch (e) {
      retireFeedback = `Retirement failed: ${e instanceof Error ? e.message : 'Server rejected retirement.'}`;
    }
  }

  function applyConfirmedEffort(level: string): void {
    if (effortNegotiation.status !== 'needs_confirmation') return;
    const confirmed = confirmEffortMapping(effortNegotiation.proposal, level);
    if (confirmed.ok) {
      confirmedEffortChoice = confirmed.proposal.confirmedEffort ?? level;
    }
  }

  function toggleModality(mod: ModelModality): void {
    selectedModalities = selectedModalities.includes(mod)
      ? selectedModalities.filter((m) => m !== mod)
      : [...selectedModalities, mod];
  }
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('agent-accounts')} />
  <PageBody width="readable">
    <SectionIntro>
      Manage separate work and personal logins for Codex and Claude Code. Choose the login when you start a thread.
    </SectionIntro>
    <SettingsGroup title="Provider">
      <div class="provider">
        <select class="input" aria-label="Provider" bind:value={provider} onchange={() => { account = ''; signedIn = null; }}>
          {#each providers as p (p)}<option value={p}>{harnessLabel(p)}</option>{/each}
        </select>
        <span>{tool.checked && tool.available ? tool.version ? `CLI ${tool.version}` : 'CLI installed' : tool.message}</span>
      </div>
      {#if provider === 'codex' || provider === 'claude'}
        {#key provider}
          <AccountPicker {provider} workspaceId={ws.currentId ?? SCRATCH_WORKSPACE_ID} value={account}
            onchange={chooseAccount} onchecked={checked} />
        {/key}
      {/if}
      {#if caps || connected}
        <div class="delivery" data-testid="account-delivery">
          <p>Provider defaults · {features.length ? features.join(' · ') : 'Text only'}</p>
          {#if connected}
            <p>Connected · {connected.title} · {connected.capabilities?.steer ? 'Steering available' : 'Queue only'}</p>
          {/if}
          <span>While working, Enter will <strong>{delivery.action === 'steer' ? 'Steer' : 'Queue'}</strong>.</span>
        </div>
      {/if}
      {#if selectedLoginFailure}
        <div class="notice danger" data-testid="account-login-failure"
          use:announceShown={selectedLoginFailure.accountLabel + ' · ' + selectedLoginFailure.sanitizedError}>
          <strong>Sign-in issue on {selectedLoginFailure.accountLabel}</strong>
          <p>{selectedLoginFailure.sanitizedError}</p>
          <p>{selectedLoginFailure.remediation}</p>
          <div>
            <button
              type="button"
              class="btn small"
              disabled={loginRetryBusy}
              data-testid="account-login-retry"
              onclick={() => void retryFailedLogin(selectedLoginFailure!)}
            >
              {loginRetryBusy ? 'Checking…' : `Check ${selectedLoginFailure.accountLabel} sign-in again`}
            </button>
          </div>
        </div>
      {/if}
      {#if impactError}
        <div class="notice danger" data-testid="account-impact-error" use:announceShown={impactError}>
          <strong>Couldn’t check affected jobs</strong>
          <p>{impactError}</p>
        </div>
      {/if}
    </SettingsGroup>

    <SettingsGroup title="Account health and models">
      <!-- OT-04.15: Always display BOTH independent sign-in and model catalog probe results -->
      <div class="probe-grid" data-testid="account-health-probes">
        <div class="probe-card" data-status={healthReport.signIn.status}>
          <strong>Sign-in probe</strong>
          <span>{healthReport.signIn.status} · {healthReport.signIn.detail}</span>
        </div>
        <div class="probe-card" data-status={healthReport.catalog.status}>
          <strong>Model catalog probe</strong>
          <span>{healthReport.catalog.status} · {healthReport.catalog.detail}</span>
        </div>
      </div>
      <p class="probe-summary" data-testid="account-health-summary">{healthReport.summary}</p>

      {#if profile}
        <div class="provider">
          <p>
            {#if catalog.failed}Account catalog unavailable.
            {:else if !catalog.rows}Reading this account’s catalog…
            {:else}
              {catalog.rows.length} models for the selected account
              {#if catalog.modified && !Number.isNaN(Date.parse(catalog.modified))} · Updated <time datetime={new Date(catalog.modified).toISOString()} title={formatDateTime(catalog.modified)}>{rel(catalog.modified)}</time>
              {:else if catalog.readAt} · Read {rel(catalog.readAt)}{/if}
            {/if}
          </p>
          <button class="btn small" type="button" onclick={catalog.retry}>Reload models</button>
        </div>
      {:else if failed}
        <LoadState what="catalog dates" loading={false} empty error="Catalog date unavailable." variant="compact" onretry={loadDates} />
      {:else if fetched}
        {@const entry = fetched[provider]}
        <p>{harnessLabel(provider)} catalog · {entry?.fetched_at ? `Updated ${rel(entry.fetched_at)}` : 'No refresh date'}{entry?.stale ? ' · Stale' : ''}</p>
      {/if}

      <LoadState variant="compact" what="models" loading={!!profile && !catalog.rows && !catalog.failed}
        error={catalog.failed ? 'Couldn’t load models for this account.' : ''} empty={!models.length} onretry={catalog.retry}>
        {#snippet emptyView()}<p>No cached models yet. Check the login and open the agent to refresh its catalog.</p>{/snippet}
        {#each models as m}
          {@const levels = pickerEfforts(provider, m.id, catalog.meta, caps?.efforts)}
          <div class="model">
            <strong>{m.label || m.id}</strong>
            {#if levels.length}<span>{levels.map(formatEffortLabel).join(' · ')}</span>{/if}
          </div>
        {/each}
      </LoadState>
    </SettingsGroup>

    <AgentAccountsGovernance
      {account}
      {selectedLabel}
      {providers}
      {providerAccountsForSelected}
      {pinDecision}
      approvedAccountIds={diagnostics.workspacePinPolicy.approvedAccountIds}
      {pinSaving}
      {quotaRows}
      {selectedExecutable}
      {overrideReport}
      {selectedModalities}
      {equivalentReport}
      {effortNegotiation}
      {probeEffort}
      {confirmedEffortChoice}
      bind:fallbackProvider
      {billingFlag}
      {latencySummary}
      bind:renameDraft
      {renameFeedback}
      {retireImpact}
      bind:retireTargetId
      {retireFeedback}
      ontogglepin={toggleWorkspacePin}
      ontogglemodality={toggleModality}
      onconfirmeffort={applyConfirmedEffort}
      onrename={applyRename}
      onretire={applyRetire}
    />
  </PageBody>
</div>

<style>
  .delivery { display: grid; gap: var(--sp-1); overflow-wrap: anywhere; }
  .delivery strong { color: var(--text); }
  .provider { display: flex; gap: var(--sp-5); align-items: center; flex-wrap: wrap; }
  select { max-inline-size: 100%; inline-size: auto; }
  @media (pointer: coarse) {
    select { min-block-size: var(--hit-min); }
  }
  .model { display: grid; gap: var(--sp-2); overflow-wrap: anywhere; }
  .probe-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(200px, 1fr));
    gap: var(--sp-4);
    margin-block-end: var(--sp-3);
  }
  .probe-card {
    display: grid;
    gap: var(--sp-1);
    padding-block: var(--sp-4);
    padding-inline: var(--sp-5);
    border-radius: var(--radius-m);
    border: 1px solid var(--border);
    background: var(--surface-2);
  }
  .probe-card[data-status="signed_out"],
  .probe-card[data-status="fetch_error"],
  .probe-card[data-status="cached_stale"] {
    border-color: var(--warning);
    background: var(--warning-soft);
  }
  .probe-card[data-status="provider_unavailable"],
  .probe-card[data-status="auth_error"] {
    border-color: var(--danger);
    background: var(--danger-soft);
  }
  .probe-card[data-status="signed_in"],
  .probe-card[data-status="available"] {
    border-color: var(--success);
    background: var(--success-soft);
  }
  .probe-summary { margin-block-end: var(--sp-4); }
  .notice {
    display: grid;
    gap: var(--sp-2);
    padding-block: var(--sp-4);
    padding-inline: var(--sp-5);
    border-radius: var(--radius-m);
    border-inline-start: 3px solid var(--danger);
    background: var(--danger-soft);
  }
  span, p { font-size: var(--fs-s); color: var(--text-dim); margin: 0; }
  strong { font-size: var(--fs-s); color: var(--text); }
</style>
