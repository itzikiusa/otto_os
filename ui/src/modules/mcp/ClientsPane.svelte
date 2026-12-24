<script lang="ts">
  // Connections › Clients (#/mcp/connections/clients): connect an agent or app
  // that runs outside Otto — setup snippets, access tokens, network access and
  // the troubleshooting report. The report stays open with what was typed in it
  // while the catalog is read again.
  import LoadState from '../../lib/components/LoadState.svelte';
  import { mcpCpApi } from '../../lib/api/mcp';
  import type { McpOttoServerStatus } from '../../lib/api/types';
  import { loadErrorText } from '../../lib/loadError';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import type { CatalogRead, ClientObservation, Symptom, Transport } from './connectionSummary';
  import ExposePanel from './ExposePanel.svelte';
  import McpConnectionHelp from './McpConnectionHelp.svelte';
  import { byCategory } from './toolCatalog';

  let { refreshKey = 0 }: { refreshKey?: number } = $props();

  let status = $state.raw<McpOttoServerStatus | null>(null);
  let loading = $state(false);
  let loadError = $state<string | null>(null);
  let read = $state.raw<CatalogRead | null>(null);
  let lastSuccess: number | null = null;
  let request = 0;

  let helpOpen = $state(false);
  let transport = $state<Transport>('unknown');
  let symptom = $state<Symptom>('unknown');
  let observation = $state<ClientObservation>({});

  const isMcpAdmin = $derived(auth.can('mcp', 'admin'));
  const outage = $derived(!!loadError && !status);
  /** What a token can be limited to: every tool, and the REST calls Code Mode offers. */
  const groups = $derived(byCategory([...(status?.tools ?? []), ...(status?.code_apis ?? []).filter((op) => op.enabled)]));

  async function load(): Promise<void> {
    const mine = ++request;
    const start = performance.now();
    loading = true;
    loadError = null;
    try {
      const next = await mcpCpApi.cpOttoServer();
      if (mine !== request) return;
      status = next;
      lastSuccess = Date.now();
      read = { elapsedMs: performance.now() - start, enabled: next.enabled, lastSuccess };
    } catch (e) {
      if (mine !== request) return;
      status = null;
      loadError = loadErrorText(e);
      read = { elapsedMs: performance.now() - start, enabled: null, lastSuccess };
    } finally {
      if (mine === request) loading = false;
    }
  }
  /** The settings changed elsewhere. This never replaces a read the person
   *  asked for, or the report about it, and a failed one keeps what is shown. */
  async function refreshQuietly(): Promise<void> {
    const seen = request;
    try {
      const next = await mcpCpApi.cpOttoServer();
      if (seen !== request || loading) return;
      status = next;
      loadError = null;
    } catch {
      /* keep what is shown */
    }
  }
  $effect(() => {
    void refreshKey;
    void load();
  });
  useResourceSync({ kinds: ['mcp_otto_server'], refetch: refreshQuietly, ignoreOwn: true });
</script>

<div class="clients" data-testid="mcp-clients">
  <header>
    <h2>Connect a client</h2>
    <p>Let an agent or app outside Otto use Otto’s tools. Each client signs in with its own token.</p>
  </header>

  {#if outage}
    <div data-testid="mcp-outage">
      <LoadState what="the MCP control plane" variant="compact" error={loadError} empty onretry={() => void load()} />
    </div>
  {:else if status && !status.enabled}
    <p class="off" role="note" data-testid="mcp-clients-off">
      Outside clients are off, so none can connect. <a href="#/mcp/access">Turn them on in Access</a>, under “For every tool”.
    </p>
  {/if}
  {#if read}
    <McpConnectionHelp {read} bind:open={helpOpen} bind:transport bind:symptom bind:client={observation} />
  {/if}
  {#if status}
    <ExposePanel {groups} {isMcpAdmin} defaultCodeMode={status.code_mode_default} />
  {:else if loading && !read}
    <LoadState what="client setup" loading empty rows={3} />
  {/if}
</div>

<style>
  .clients {
    display: flex;
    flex-direction: column;
    gap: var(--sp-6);
    max-inline-size: 760px;
    padding: var(--sp-6) var(--sp-7);
  }
  h2 {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  header p {
    margin: var(--sp-2) 0 0;
    color: var(--text-dim);
  }
  .off {
    margin: 0;
    padding: var(--sp-4) var(--sp-5);
    border-radius: var(--radius-s);
    background: var(--warning-soft);
  }
</style>
