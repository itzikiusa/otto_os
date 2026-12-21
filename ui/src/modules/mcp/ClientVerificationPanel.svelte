<script lang="ts">
  // Per-client post-upgrade verification panel (OT-24.01).
  // Shows each connected MCP client independently (local stdio bridges, paired
  // Macs, direct HTTP clients) with its handshake, catalog access, and harmless
  // read proof against the active daemon version, plus exact repair steps.
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { loadErrorText } from '../../lib/loadError';
  import { toastError } from '../../lib/toastError';
  import { mcpCpExtraApi } from './cp-api';
  import {
    sortClientsForReview,
    statusBadge,
    transportLabel,
    upgradeHeadline,
    type McpClientUpgradeSummary,
    type McpClientVerificationRecord,
  } from './clientVerification';

  interface Props {
    refreshKey?: number;
  }

  let { refreshKey = 0 }: Props = $props();

  let summary = $state.raw<McpClientUpgradeSummary | null>(null);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let busyId = $state<Record<string, boolean>>({});
  let verifyingAll = $state(false);
  let loadSeq = 0;

  const sortedClients = $derived(summary ? sortClientsForReview(summary.clients) : []);

  async function load(): Promise<void> {
    const seq = ++loadSeq;
    loading = true;
    error = null;
    try {
      const next = await mcpCpExtraApi.clientVerifications();
      if (seq !== loadSeq) return;
      summary = next;
    } catch (e) {
      if (seq !== loadSeq) return;
      error = loadErrorText(e);
    } finally {
      if (seq === loadSeq) loading = false;
    }
  }

  async function verifyOne(c: McpClientVerificationRecord): Promise<void> {
    if (busyId[c.client_id]) return;
    busyId = { ...busyId, [c.client_id]: true };
    try {
      const updated = await mcpCpExtraApi.verifyClient(c.client_id);
      if (summary) {
        const nextClients = summary.clients.map((x) =>
          x.client_id === updated.client_id ? updated : x,
        );
        const count = (s: McpClientVerificationRecord['status']) =>
          nextClients.filter((x) => x.status === s).length;
        const verified = count('verified');
        summary = {
          ...summary,
          clients: nextClients,
          total: nextClients.length,
          verified,
          partial: count('partial'),
          stale: count('stale'),
          failed: count('failed'),
          unverified: count('unverified'),
          all_verified: nextClients.length > 0 && verified === nextClients.length,
        };
      }
    } catch (e) {
      toastError(`Couldn’t verify ${c.client_name}`, e);
    } finally {
      const next = { ...busyId };
      delete next[c.client_id];
      busyId = next;
    }
  }

  async function verifyAll(): Promise<void> {
    if (verifyingAll) return;
    verifyingAll = true;
    try {
      summary = await mcpCpExtraApi.verifyAllClients();
      error = null;
    } catch (e) {
      toastError('Couldn’t verify connected clients', e);
    } finally {
      verifyingAll = false;
    }
  }

  $effect(() => {
    void refreshKey;
    void load();
  });
</script>

<section class="cv-panel" data-testid="mcp-client-verification">
  <div class="cv-head">
    <div class="cv-title">
      <h4 class="cv-sec">Connected MCP clients · Post-upgrade check</h4>
      {#if summary}
        <span class="cv-sub">{upgradeHeadline(summary)}</span>
      {/if}
    </div>
    <button
      type="button"
      class="btn small"
      disabled={loading || verifyingAll}
      onclick={() => void verifyAll()}
    >
      {verifyingAll ? 'Checking…' : 'Verify all'}
    </button>
  </div>

  {#if error && !summary}
    <LoadState what="client verification" variant="compact" {error} empty onretry={() => void load()} />
  {:else if loading && !summary}
    <LoadState what="client verification" variant="compact" loading empty rows={1} />
  {:else if sortedClients.length === 0}
    <p class="cv-empty">
      Each connected local client, paired Mac, or direct HTTP client appears here after it handshakes with Otto so you can confirm catalog access and a harmless read per client after upgrades.
    </p>
  {:else}
    <ul class="cv-list">
      {#each sortedClients as c (c.client_id)}
        {@const badge = statusBadge(c.status)}
        <li class="cv-row" data-testid="mcp-client-row" data-client-status={c.status}>
          <div class="cv-row-head">
            <div class="cv-id">
              <strong class="cv-name">{c.client_name}</strong>
              <Badge tone="neutral" label={transportLabel(c.transport)} />
              {#if c.peer_label}
                <span class="cv-peer">{c.peer_label}</span>
              {/if}
            </div>
            <div class="cv-actions">
              <Badge tone={badge.tone} label={badge.label} dot />
              <button
                type="button"
                class="btn small"
                disabled={busyId[c.client_id]}
                onclick={() => void verifyOne(c)}
              >
                {busyId[c.client_id] ? 'Checking…' : 'Verify'}
              </button>
            </div>
          </div>

          <div class="cv-proofs">
            <span class="cv-proof" class:ok={c.handshake_verified}>
              <Icon name={c.handshake_verified ? 'check' : 'clock'} size={12} />
              Handshake{c.daemon_version_seen ? ` (v${c.daemon_version_seen})` : ''}
            </span>
            <span class="cv-proof" class:ok={c.catalog_verified}>
              <Icon name={c.catalog_verified ? 'check' : 'clock'} size={12} />
              Catalog{c.catalog_verified && c.catalog_tool_count != null ? ` (${c.catalog_tool_count} tools)` : ''}
            </span>
            <span class="cv-proof" class:ok={c.read_verified}>
              <Icon name={c.read_verified ? 'check' : 'clock'} size={12} />
              Harmless read{c.read_verified && c.read_tool_name ? ` (${c.read_tool_name})` : ''}
            </span>
          </div>

          {#if c.last_error}
            <p class="cv-err">{c.last_error}</p>
          {/if}

          {#if c.repair}
            <div class="cv-repair">
              <div class="cv-repair-head">
                <span class="cv-repair-title">{c.repair.title}</span>
                {#if c.repair.command}
                  <button
                    type="button"
                    class="btn small ghost"
                    onclick={() => void copyWithToast(c.repair!.command!, 'repair command')}
                  >
                    Copy <code>{c.repair.command}</code>
                  </button>
                {/if}
              </div>
              <ol class="cv-steps">
                {#each c.repair.steps as step (step)}
                  <li>{step}</li>
                {/each}
              </ol>
            </div>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</section>

<style>
  .cv-panel {
    display: flex;
    flex-direction: column;
    gap: 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    padding: 14px;
  }
  .cv-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }
  .cv-title {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-inline-size: 0;
  }
  .cv-sec {
    margin: 0;
    font-size: var(--fs-s);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .cv-sub {
    font-size: var(--fs-s);
    color: var(--text);
  }
  .cv-empty {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .cv-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .cv-row {
    display: flex;
    flex-direction: column;
    gap: 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    padding: 10px 12px;
  }
  .cv-row-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
  }
  .cv-id,
  .cv-actions {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .cv-name {
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .cv-peer {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .cv-proofs {
    display: flex;
    flex-wrap: wrap;
    gap: 12px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .cv-proof {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .cv-proof.ok {
    color: var(--success);
  }
  .cv-err {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--danger);
  }
  .cv-repair {
    border-inline-start: 2px solid var(--warning);
    padding-inline-start: 10px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .cv-repair-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
  }
  .cv-repair-title {
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text);
  }
  .cv-steps {
    margin: 0;
    padding-inline-start: 18px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
</style>
