<script lang="ts">
  import { formatDateTime } from '../../lib/intlCache';
  import { onDestroy } from 'svelte';
  import AccountPicker from '../../lib/components/AccountPicker.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { formatEffortLabel, pickerEfforts } from '../../lib/providerModels';
  import { agentProviders, defaultAgentProvider, harnessLabel, providerReadiness, runtimeBaselineCaps } from '../../lib/providers';
  import { api } from '../../lib/api/client';
  import { rel } from '../../lib/stores/now.svelte';
  import { accountDelivery } from './accountDelivery.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { accountCatalog, refreshProviderAccounts } from '../../lib/stores/providerAccounts.svelte';
  import { ws, SCRATCH_WORKSPACE_ID } from '../../lib/stores/workspace.svelte';
  import { sectionLabel } from './sections';
  import SectionIntro from './SectionIntro.svelte';
  import SettingsGroup from './SettingsGroup.svelte';
  import { usePagePoll } from '../../lib/pagePoll.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';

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
  onDestroy(() => {
    destroyed = true;
    datesSeq++;
    datesAbort?.abort();
    datesAbort = null;
  });
  async function loadDates(background = false): Promise<boolean> {
    const seq = ++datesSeq;
    datesAbort?.abort();
    const ctl = typeof AbortController !== 'undefined' ? new AbortController() : null;
    datesAbort = ctl;
    if (!background) failed = false;
    try {
      const dates = await api.get<{ providers: NonNullable<typeof fetched> }>('/providers/models', ctl?.signal);
      if (destroyed || seq !== datesSeq || ctl?.signal.aborted) return true;
      fetched = dates.providers;
      failed = false;
      return true;
    } catch {
      if (!background && !destroyed && seq === datesSeq && !ctl?.signal.aborted) failed = true;
      return false;
    } finally {
      if (datesAbort === ctl) datesAbort = null;
    }
  }
  $effect(() => { void loadDates(); });
  // The daemon refreshes model lists on its own schedule; this reads its table.
  usePagePoll(() => loadDates(true), 60_000);
  // A provider changed elsewhere, or the nightly update brought a new CLI version.
  useResourceSync({ kinds: ['settings'], refetch: () => auth.followMeta() });
  const models = $derived(catalog.meta?.provider_models?.[provider] ?? []);
  const delivery = accountDelivery(() => provider, () => account, () => !!caps?.steer);
  const connected = $derived(delivery.connected);
  function chooseAccount(id: string): void {
    account = id;
    signedIn = null;
    refreshProviderAccounts();
  }
  function checked(id: string, ok: boolean): void {
    if (id !== account) return;
    signedIn = ok;
    if (ok && profile) catalog.retry();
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
    </SettingsGroup>
    <SettingsGroup title="Models and reasoning">
      {#if signedIn === false}
        <p>Sign in to this account, then check sign-in to reload its models.</p>
      {:else}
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
          {#if catalog.rows}<button class="btn small" type="button" onclick={catalog.retry}>Reload models</button>{/if}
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
      {/if}
    </SettingsGroup>
  </PageBody>
</div>

<style>
  .delivery { display: grid; gap: var(--sp-1); overflow-wrap: anywhere; }
  .delivery strong { color: var(--text); }
  .provider { display: flex; gap: 12px; align-items: center; flex-wrap: wrap; }
  select { max-inline-size: 100%; inline-size: auto; }
  @media (pointer: coarse) {
    select { min-block-size: var(--hit-min); }
  }
  .model { display: grid; gap: 4px; overflow-wrap: anywhere; }
  span, p { font-size: var(--fs-s); color: var(--text-dim); margin: 0; }
</style>
