<script lang="ts">
  // Catalog safety & operations panel: alias conflict detection (OT-24.13),
  // turn-boundary catalog refresh queue (OT-24.28), workspace visibility
  // explanation (OT-24.04), schema provenance (OT-24.06), and migration catalog
  // comparison (OT-24.05).
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { toastError } from '../../lib/toastError';
  import { toasts } from '../../lib/toast.svelte';
  import type { McpServerDetail } from '../../lib/api/types';
  import { mcpCpExtraApi } from './cp-api';
  import {
    detectServerAliasConflicts,
    formatSchemaProvenanceLabel,
    migrationReadinessBadge,
    type AliasConflictReport,
    type CatalogMigrationComparison,
    type CatalogRefreshQueueSnapshot,
    type CatalogToolEntry,
    type ServerSchemaProvenanceState,
    type WorkspaceVisibilityExplanation,
  } from './catalogOps';
  import { safeJsonParseResult } from '../../lib/safeJson';

  interface Props {
    wsId: string | null;
    servers: McpServerDetail[];
    refreshKey?: number;
  }
  let { wsId, servers, refreshKey = 0 }: Props = $props();

  let aliasReport = $state.raw<AliasConflictReport | null>(null);
  let queueSnap = $state.raw<CatalogRefreshQueueSnapshot | null>(null);
  let selectedServerId = $state('');
  let provenance = $state.raw<ServerSchemaProvenanceState | null>(null);
  let toolNameInput = $state('');
  let visibility = $state.raw<WorkspaceVisibilityExplanation | null>(null);
  let directCatalogJson = $state('[]');
  let migrationDiff = $state.raw<CatalogMigrationComparison | null>(null);
  let busy = $state(false);
  let open = $state(false);

  const localConflicts = $derived(detectServerAliasConflicts(servers));
  const activeConflicts = $derived(aliasReport ?? localConflicts);

  $effect(() => {
    if (!selectedServerId && servers.length > 0) {
      selectedServerId = servers[0].id;
    }
  });

  async function load(): Promise<void> {
    if (!open) return;
    try {
      const [aliases, queue] = await Promise.all([
        mcpCpExtraApi.aliasConflicts(wsId).catch(() => null),
        mcpCpExtraApi.refreshQueue().catch(() => null),
      ]);
      if (aliases) aliasReport = aliases;
      if (queue) queueSnap = queue;
      if (selectedServerId) {
        provenance = await mcpCpExtraApi.schemaProvenance(selectedServerId).catch(() => null);
      }
    } catch {
      // Fall back to local server conflict detection cleanly.
    }
  }

  $effect(() => {
    void wsId;
    void refreshKey;
    void open;
    void selectedServerId;
    void load();
  });

  async function checkVisibility(): Promise<void> {
    if (!selectedServerId || !toolNameInput.trim()) return;
    busy = true;
    try {
      visibility = await mcpCpExtraApi.toolVisibility(selectedServerId, toolNameInput.trim(), wsId);
    } catch (e) {
      toastError('Couldn’t explain tool visibility', e);
    } finally {
      busy = false;
    }
  }

  async function queueServerRefresh(): Promise<void> {
    if (!selectedServerId) return;
    busy = true;
    try {
      const res = await mcpCpExtraApi.queueRefresh({
        server_id: selectedServerId,
        reason: 'Operator scheduled safe turn-boundary catalog refresh',
        force_immediate: false,
      });
      if (res.decision === 'failed') {
        toastError('Couldn’t refresh the catalog', new Error(res.summary));
      } else if (res.decision === 'refused_mid_turn') {
        toasts.info('Refresh refused mid-turn', res.summary);
      } else {
        toasts.success(res.decision === 'applied' ? 'Catalog refreshed' : 'Refresh queued', res.summary);
      }
      queueSnap = await mcpCpExtraApi.refreshQueue().catch(() => queueSnap);
    } catch (e) {
      toastError('Couldn’t queue catalog refresh', e);
    } finally {
      busy = false;
    }
  }

  async function runCatalogCompare(): Promise<void> {
    if (!selectedServerId) return;
    const parsed = safeJsonParseResult<unknown>(directCatalogJson.trim() || '[]');
    if (!parsed.ok || !Array.isArray(parsed.value)) {
      toasts.error('Invalid direct catalog JSON', 'Provide a JSON array of direct tool entries.');
      return;
    }
    busy = true;
    try {
      migrationDiff = await mcpCpExtraApi.compareCatalogs(
        selectedServerId,
        parsed.value as CatalogToolEntry[],
        wsId,
      );
    } catch (e) {
      toastError('Couldn’t compare catalogs', e);
    } finally {
      busy = false;
    }
  }
</script>

<section class="cop-panel" data-testid="mcp-catalog-ops">
  {#if activeConflicts.has_conflicts}
    <div class="cop-alert" data-testid="mcp-alias-conflicts">
      <Icon name="warning" size={14} />
      <div class="cop-alert-body">
        <strong>{activeConflicts.conflicts.length} server alias conflict(s) detected</strong>
        {#each activeConflicts.conflicts as conflict (conflict.canonical_key + ':' + conflict.kind)}
          <p class="cop-line">{conflict.summary} {conflict.remediation}</p>
        {/each}
      </div>
    </div>
  {/if}

  <details bind:open class="cop-details">
    <summary class="cop-summary">
      <span>Catalog visibility, schema versions &amp; turn-boundary refresh queue</span>
      {#if queueSnap && queueSnap.pending_count > 0}
        <Badge tone="warn" label={`${queueSnap.pending_count} queued`} />
      {/if}
    </summary>

    <div class="cop-body">
      <div class="cop-controls">
        <label class="cop-field">
          <span>Server</span>
          <select class="input" bind:value={selectedServerId} aria-label="Inspect server">
            {#if servers.length === 0}
              <option value="">No registered servers</option>
            {/if}
            {#each servers as s (s.id)}
              <option value={s.id}>{s.name}</option>
            {/each}
          </select>
        </label>

        <label class="cop-field">
          <span>Tool name</span>
          <input
            class="input"
            type="text"
            dir="ltr"
            bind:value={toolNameInput}
            placeholder="e.g. list_issues"
            aria-label="Tool name for workspace visibility check"
          />
        </label>

        <div class="cop-actions">
          <button
            type="button"
            class="btn small"
            disabled={busy || !selectedServerId || !toolNameInput.trim()}
            onclick={() => void checkVisibility()}
          >
            Explain visibility
          </button>
          <button
            type="button"
            class="btn small ghost"
            disabled={busy || !selectedServerId}
            onclick={() => void queueServerRefresh()}
          >
            Queue refresh at turn boundary
          </button>
        </div>
      </div>

      {#if provenance?.latest_handshake}
        <div class="cop-card" data-testid="mcp-schema-provenance">
          <div class="cop-card-head">
            <span class="cop-label">Schema provenance</span>
            <Badge
              tone="info"
              label={`${provenance.latest_handshake.server_info_name} v${provenance.latest_handshake.server_info_version}`}
            />
            <Badge tone="neutral" label={`MCP ${provenance.latest_handshake.protocol_version}`} />
          </div>
          {#if Object.keys(provenance.tools).length > 0}
            <ul class="cop-list">
              {#each Object.values(provenance.tools).slice(0, 6) as tp (tp.tool_name)}
                <li>
                  <code>{tp.tool_name}</code>
                  <span class="cop-dim">{formatSchemaProvenanceLabel(tp)}</span>
                </li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}

      {#if visibility}
        <div class="cop-card" data-testid="mcp-workspace-visibility">
          <div class="cop-card-head">
            <span class="cop-label">Workspace visibility · <code>{visibility.tool_name}</code></span>
            <Badge
              tone={visibility.can_invoke ? 'ok' : visibility.visible ? 'warn' : 'bad'}
              label={visibility.can_invoke
                ? 'Visible & invokable'
                : visibility.visible
                  ? 'Visible only (invoke blocked)'
                  : 'Unavailable / refused'}
              dot
            />
          </div>
          <p class="cop-line">{visibility.summary}</p>
          <ul class="cop-list">
            {#each visibility.factors as f (f.stage)}
              <li>
                <Badge tone={f.passed ? 'ok' : 'bad'} label={f.stage} />
                <span>{f.summary}</span>
              </li>
            {/each}
          </ul>
        </div>
      {/if}

      <div class="cop-card" data-testid="mcp-catalog-compare">
        <div class="cop-card-head">
          <span class="cop-label">Direct vs governed migration diff</span>
          {#if migrationDiff}
            {@const rb = migrationReadinessBadge(migrationDiff.readiness)}
            <Badge tone={rb.tone} label={rb.label} dot />
          {/if}
        </div>
        <div class="cop-controls">
          <label class="cop-field">
            <span>Direct catalog tools (JSON array)</span>
            <input
              class="input"
              type="text"
              dir="ltr"
              bind:value={directCatalogJson}
              placeholder={'[{"name":"list_issues","input_schema":{"type":"object"}}]'}
              aria-label="Direct catalog tools JSON"
            />
          </label>
          <div class="cop-actions">
            <button
              type="button"
              class="btn small ghost"
              disabled={busy || !selectedServerId}
              onclick={() => void runCatalogCompare()}
            >
              Compare catalogs
            </button>
          </div>
        </div>
        {#if migrationDiff}
          <p class="cop-dim">
            {migrationDiff.matched_count} matched · {migrationDiff.restricted_count} restricted ·
            {migrationDiff.diverged_count} diverged · {migrationDiff.missing_in_governed} missing in governed
          </p>
          {#if migrationDiff.entries.length > 0}
            <ul class="cop-list">
              {#each migrationDiff.entries.slice(0, 10) as entry (entry.tool_name)}
                <li>
                  <Badge
                    tone={entry.status === 'matched' ? 'ok' : entry.status === 'governance_restricted' ? 'warn' : 'bad'}
                    label={entry.status}
                  />
                  <code>{entry.tool_name}</code>
                  <span class="cop-dim">{entry.summary}</span>
                </li>
              {/each}
            </ul>
          {/if}
        {/if}
      </div>

      {#if queueSnap}
        <div class="cop-card" data-testid="mcp-refresh-queue">
          <div class="cop-card-head">
            <span class="cop-label">Turn-boundary refresh queue</span>
            <Badge tone="neutral" label={`${queueSnap.active_turns.length} active turn(s)`} />
            <Badge tone={queueSnap.pending_count > 0 ? 'warn' : 'ok'} label={`${queueSnap.pending_count} pending`} />
          </div>
          {#if queueSnap.items.length === 0}
            <p class="cop-dim">No queued catalog refreshes. Refreshes wait for active turns to finish before swapping schemas.</p>
          {:else}
            <ul class="cop-list">
              {#each queueSnap.items.slice(0, 5) as item (item.id)}
                <li>
                  <Badge
                    tone={item.status === 'applied' ? 'ok' : item.status === 'queued_for_turn_boundary' ? 'warn' : 'bad'}
                    label={item.status}
                  />
                  <span>{item.server_name} · {item.reason}</span>
                </li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}
    </div>
  </details>
</section>

<style>
  .cop-panel {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .cop-alert {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-2);
    padding: var(--sp-2) var(--sp-3);
    border: 1px solid var(--warning);
    border-inline-start: 3px solid var(--warning);
    border-radius: var(--radius-m);
    background: var(--warning-soft);
    font-size: var(--fs-s);
    color: var(--text);
  }
  .cop-alert-body {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    min-inline-size: 0;
  }
  .cop-alert strong {
    font-weight: 600;
  }
  .cop-details {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    padding: var(--sp-2) var(--sp-3);
  }
  .cop-summary {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    cursor: pointer;
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text);
    padding-block: var(--sp-1);
  }
  .cop-body {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    padding-block-start: var(--sp-2);
  }
  .cop-controls {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
    gap: var(--sp-2);
    align-items: end;
  }
  .cop-field {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .cop-actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-2);
  }
  .cop-card {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding: var(--sp-2) var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    font-size: var(--fs-s);
  }
  .cop-card-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
  }
  .cop-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .cop-line,
  .cop-dim {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .cop-dim {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .cop-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    font-size: var(--fs-xs);
  }
  .cop-list li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
  }
  code {
    font-family: var(--font-mono);
  }
</style>
