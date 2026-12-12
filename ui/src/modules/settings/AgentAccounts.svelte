<script lang="ts">
  import AccountPicker from '../../lib/components/AccountPicker.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { formatEffortLabel, pickerEfforts } from '../../lib/providerModels';
  import { agentProviders, defaultAgentProvider, harnessLabel, providerReadiness, runtimeBaselineCaps } from '../../lib/providers';
  import { auth } from '../../lib/stores/auth.svelte';
  import { accountCatalog, refreshProviderAccounts } from '../../lib/stores/providerAccounts.svelte';
  import { ws, SCRATCH_WORKSPACE_ID } from '../../lib/stores/workspace.svelte';
  import { sectionLabel } from './sections';
  import SectionIntro from './SectionIntro.svelte';
  import SettingsGroup from './SettingsGroup.svelte';

  const providers = $derived([...new Set([...agentProviders(), 'codex', 'claude'])]);
  let provider = $state(defaultAgentProvider());
  let account = $state('');
  const tool = $derived(providerReadiness(provider));
  const caps = $derived(runtimeBaselineCaps(provider, auth.meta));
  const features = $derived([caps?.steer && 'Steering', caps?.images && 'Images', caps?.files && 'PDFs', caps?.plan && 'Plan mode'].filter(Boolean));
  const profile = $derived(provider === 'codex' ? account : '');
  const catalog = accountCatalog(() => profile);
  const models = $derived(catalog.meta?.provider_models?.[provider] ?? []);
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('agent-accounts')} />
  <PageBody width="readable">
    <SectionIntro>
      Manage separate work and personal logins for Codex and Claude Code. Choose the login when you start a thread.
    </SectionIntro>
    <SettingsGroup title="Provider">
      <div class="provider">
        <select class="input" aria-label="Provider" bind:value={provider} onchange={() => account = ''}>
          {#each providers as p (p)}<option value={p}>{harnessLabel(p)}</option>{/each}
        </select>
        <span>{tool.checked && tool.available ? tool.version ? `CLI ${tool.version}` : 'CLI installed' : tool.message}</span>
      </div>
      {#if provider === 'codex' || provider === 'claude'}
        {#key provider}
          <AccountPicker {provider} workspaceId={ws.currentId ?? SCRATCH_WORKSPACE_ID} value={account}
            onchange={(id) => { account = id; refreshProviderAccounts(); }} />
        {/key}
      {/if}
      {#if caps}
        <p>New threads support {features.length ? features.join(' · ') : 'text'}. The running agent reports any changes after it connects.</p>
      {/if}
    </SettingsGroup>
    <SettingsGroup title="Models and reasoning">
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
  </PageBody>
</div>

<style>
  .provider { display: flex; gap: 12px; align-items: center; flex-wrap: wrap; }
  select { max-inline-size: 100%; inline-size: auto; }
  @media (pointer: coarse) {
    select { min-block-size: var(--hit-min); }
  }
  .model { display: grid; gap: 4px; overflow-wrap: anywhere; }
  span, p { font-size: var(--fs-s); color: var(--text-dim); margin: 0; }
</style>
