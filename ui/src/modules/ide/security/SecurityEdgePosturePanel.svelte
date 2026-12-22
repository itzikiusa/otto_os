<script lang="ts">
  import { onMount } from 'svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { api } from '../../../lib/api/client';
  import type {
    EdgeAuditResponse,
    EdgeProviderConfig,
    EdgeProviderDescriptor,
    EdgeProviderKind,
    ProjectEdgeSecurity,
    UpsertEdgeProviderRequest,
  } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { loadErrorText } from '../../../lib/loadError';

  interface Props {
    base: string;
    acting: boolean;
    active: boolean;
    when: (date: string) => string;
    onAuditDone: (scanId: string) => Promise<void>;
  }

  let { base, acting, active, when, onAuditDone }: Props = $props();

  let edge = $state<ProjectEdgeSecurity | null>(null);
  let loading = $state(true);
  let loadError = $state('');
  let actionError = $state('');
  let notice = $state('');
  let busy = $state<'save' | 'audit' | 'remove' | null>(null);
  let selectedProvider = $state<EdgeProviderKind | ''>('');
  let resourceId = $state('');
  let label = $state('');
  let accountId = $state('');
  let apiToken = $state('');
  let alive = true;

  const selectedDescriptor = $derived<EdgeProviderDescriptor | null>(
    edge?.supported.find((d) => d.id === selectedProvider) ?? edge?.supported[0] ?? null,
  );
  const configured = $derived<EdgeProviderConfig | null>(
    edge?.providers.find((p) => p.provider === (selectedDescriptor?.id ?? selectedProvider)) ?? null,
  );
  const subtitle = $derived.by(() => {
    const providers = edge?.providers ?? [];
    if (providers.length === 0) return 'Optional';
    if (providers.length === 1) {
      const only = providers[0].provider;
      const name = edge?.supported.find((d) => d.id === only)?.name ?? only;
      return `${name} configured`;
    }
    return `${providers.length} providers configured`;
  });
  const disabled = $derived(acting || busy !== null);
  const canSave = $derived(
    !disabled
      && !!selectedDescriptor
      && !!resourceId.trim()
      && (Boolean(configured?.has_token) || !!apiToken.trim()),
  );

  function syncFormForProvider(nextEdge: ProjectEdgeSecurity | null, providerId: EdgeProviderKind | ''): void {
    const supported = nextEdge?.supported ?? [];
    const target: EdgeProviderKind | '' =
      providerId && supported.some((d) => d.id === providerId)
        ? providerId
        : (nextEdge?.providers[0]?.provider ?? supported[0]?.id ?? '');
    selectedProvider = target;
    const existing = nextEdge?.providers.find((p) => p.provider === target) ?? null;
    resourceId = existing?.resource_id ?? '';
    label = existing?.label ?? '';
    accountId = existing?.account_id ?? '';
    apiToken = '';
  }

  async function loadEdge(): Promise<void> {
    loading = true;
    loadError = '';
    try {
      const next = await api.get<ProjectEdgeSecurity>(`${base}/edge`);
      if (!alive) return;
      edge = next;
      syncFormForProvider(next, selectedProvider);
    } catch (e) {
      if (alive) loadError = loadErrorText(e);
    } finally {
      if (alive) loading = false;
    }
  }

  function handleProviderChange(nextProvider: string): void {
    actionError = '';
    notice = '';
    syncFormForProvider(edge, nextProvider as EdgeProviderKind);
  }

  async function saveProvider(event?: SubmitEvent): Promise<void> {
    event?.preventDefault();
    const provider = selectedDescriptor?.id ?? selectedProvider;
    if (!provider || !resourceId.trim()) return;
    if (!configured?.has_token && !apiToken.trim()) return;
    busy = 'save';
    actionError = '';
    notice = '';
    try {
      const trimmedToken = apiToken.trim();
      const body: UpsertEdgeProviderRequest = {
        resource_id: resourceId.trim(),
        label: label.trim(),
        account_id: accountId.trim(),
        ...(trimmedToken ? { api_token: trimmedToken } : {}),
      };
      const saved = await api.put<EdgeProviderConfig>(`${base}/edge/${provider}`, body);
      if (!alive) return;
      if (edge) {
        const others = edge.providers.filter((p) => p.provider !== saved.provider);
        edge = { ...edge, providers: [...others, saved] };
      }
      apiToken = '';
      const name = selectedDescriptor?.name ?? provider;
      notice = `${name} saved. API token stays in macOS Keychain.`;
    } catch (e) {
      if (alive) actionError = loadErrorText(e);
    } finally {
      if (alive) busy = null;
    }
  }

  async function runEdgeAudit(): Promise<void> {
    const provider = selectedDescriptor?.id ?? selectedProvider;
    if (!provider || !configured) return;
    busy = 'audit';
    actionError = '';
    notice = '';
    try {
      const resp = await api.post<EdgeAuditResponse>(`${base}/edge/${provider}/audit`);
      if (!alive) return;
      notice = `Edge audit finished (${resp.findings_count} ${resp.findings_count === 1 ? 'finding' : 'findings'}).`;
      await onAuditDone(resp.scan_id);
    } catch (e) {
      if (alive) actionError = loadErrorText(e);
    } finally {
      if (alive) busy = null;
    }
  }

  async function removeProvider(): Promise<void> {
    const provider = selectedDescriptor?.id ?? selectedProvider;
    if (!provider || !configured) return;
    const name = selectedDescriptor?.name ?? provider;
    const accepted = await confirmer.ask(
      `Remove ${name} (${configured.label || configured.resource_id}) from this project and delete its API token from macOS Keychain?`,
      {
        title: `Remove ${name}?`,
        confirmLabel: 'Remove',
        danger: true,
      },
    );
    if (!accepted) return;
    busy = 'remove';
    actionError = '';
    notice = '';
    try {
      await api.del(`${base}/edge/${provider}`);
      if (!alive) return;
      if (edge) {
        const nextEdge: ProjectEdgeSecurity = {
          ...edge,
          providers: edge.providers.filter((p) => p.provider !== provider),
        };
        edge = nextEdge;
        syncFormForProvider(nextEdge, provider);
      }
      notice = `${name} removed.`;
    } catch (e) {
      if (alive) actionError = loadErrorText(e);
    } finally {
      if (alive) busy = null;
    }
  }

  onMount(() => {
    void loadEdge();
    return () => {
      alive = false;
    };
  });
</script>

<details class="sec-settings-card" data-testid="security-edge-panel">
  <summary class="sec-settings-summary">
    <span><span class="sec-chevron"><Icon name="chevronRight" size={12} /></span>Edge, WAF &amp; cloud posture</span>
    <span class="sec-muted">{subtitle}</span>
  </summary>
  <section class="sec-settings-body" aria-label="Edge, WAF and cloud posture">
    <p class="sec-muted">
      Verify read-only CDN/WAF posture (TLS, HSTS, unproxied origin DNS, WAF rules) and scan 24h firewall events for anomalies. API tokens stay in macOS Keychain.
    </p>
    {#if !loading && loadError}
      <LoadState what="edge security providers" variant="compact" error={loadError} empty onretry={() => void loadEdge()} />
    {:else if loading || !edge}
      <LoadState what="edge security providers" variant="compact" loading empty />
    {:else if !selectedDescriptor}
      <p class="sec-muted">No edge security providers are available.</p>
    {:else}
      <form class="sec-edge-form" onsubmit={(event) => void saveProvider(event)}>
        <label class="sec-field">
          <span>Provider</span>
          <select
            value={selectedDescriptor.id}
            disabled={disabled}
            onchange={(event) => handleProviderChange(event.currentTarget.value)}
          >
            {#each edge.supported as provider (provider.id)}
              <option value={provider.id}>{provider.name}</option>
            {/each}
          </select>
        </label>

        <div class="sec-settings-grid">
          <label class="sec-field">
            <span>{selectedDescriptor.resource_label}</span>
            <input
              type="text"
              dir="ltr"
              required
              placeholder={selectedDescriptor.resource_placeholder}
              bind:value={resourceId}
            />
          </label>
          <label class="sec-field">
            <span>Label (optional)</span>
            <input
              type="text"
              dir="auto"
              placeholder="example.com"
              bind:value={label}
            />
          </label>
          <label class="sec-field">
            <span>Account ID (optional)</span>
            <input
              type="text"
              dir="ltr"
              placeholder="Optional account identifier"
              bind:value={accountId}
            />
          </label>
        </div>

        <label class="sec-field">
          <span>Read-only API token</span>
          <input
            type="password"
            dir="ltr"
            autocomplete="off"
            required={!configured?.has_token}
            placeholder={configured?.has_token ? 'Stored in Keychain — enter to replace' : 'Paste read-only API token'}
            bind:value={apiToken}
          />
        </label>
        {#if selectedDescriptor.token_hint}
          <p class="sec-muted">{selectedDescriptor.token_hint}</p>
        {/if}

        <div class="sec-actions">
          <button type="submit" class="btn small primary" disabled={!canSave}>
            {busy === 'save' ? 'Saving…' : 'Save provider'}
          </button>
          {#if configured}
            <button
              type="button"
              class="btn small"
              onclick={() => void runEdgeAudit()}
              disabled={disabled || active}
            >
              {busy === 'audit' ? 'Running edge audit…' : 'Run edge audit'}
            </button>
            <button
              type="button"
              class="btn small ghost"
              onclick={() => void removeProvider()}
              disabled={disabled}
            >
              Remove
            </button>
          {/if}
        </div>

        {#if configured}
          <p class="sec-muted">
            Configured {configured.label || configured.resource_id} · updated {when(configured.updated_at)}
          </p>
        {/if}
        {#if actionError}
          <p class="sec-error" use:announceShown={{ text: actionError, assertive: true }}>{actionError}</p>
        {/if}
        {#if notice}
          <p class="sec-muted" use:announceShown={{ text: notice }}>{notice}</p>
        {/if}
      </form>
    {/if}
  </section>
</details>

<style>
  .sec-settings-card {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .sec-settings-summary {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-4);
    padding: var(--sp-5);
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
    cursor: pointer;
    list-style: none;
  }
  .sec-settings-summary::-webkit-details-marker { display: none; }
  .sec-settings-summary > :first-child { display: inline-flex; align-items: center; gap: var(--sp-3); }
  .sec-chevron { display: inline-flex; color: var(--text-dim); transition: rotate var(--dur-fast) var(--ease-out); }
  .sec-settings-card[open] > summary .sec-chevron { rotate: 90deg; }
  :global([dir='rtl']) .sec-settings-card[open] > summary .sec-chevron { rotate: -90deg; }
  .sec-settings-body {
    display: grid;
    gap: var(--sp-5);
    padding: 0 var(--sp-5) var(--sp-5);
    border-block-start: 1px solid var(--border);
    padding-block-start: var(--sp-5);
  }
  .sec-edge-form {
    display: grid;
    gap: var(--sp-4);
  }
  .sec-settings-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(150px, 1fr));
    gap: var(--sp-4);
  }
  .sec-field {
    display: grid;
    gap: var(--sp-2);
    font-size: var(--fs-s);
    color: var(--text);
    min-inline-size: 0;
  }
  .sec-field input,
  .sec-field select {
    inline-size: 100%;
    min-inline-size: 0;
    color: var(--text);
    background: var(--surface-2);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    padding: var(--sp-3) var(--sp-4);
    font-size: var(--fs-s);
  }
  .sec-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-4);
  }
  .sec-muted {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .sec-error {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--danger);
  }
</style>
