<script lang="ts">
  // Per-workspace allow/deny entries over this workspace's own servers' tools.
  // A `deny` always wins; a tool-less entry covers the whole server; with no
  // match the server's `default_tool_access` applies. Edited as a grid, saved in
  // one bulk PUT (the server replaces the whole workspace allowlist).
  import { tick } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { toastError } from '../../lib/toastError';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { plural } from '../../lib/plural';
  import { loadErrorText } from '../../lib/loadError';
  import { mcpCpApi } from '../../lib/api/mcp';
  import { toasts } from '../../lib/toast.svelte';
  import type { McpServerDetail, McpToolAccess } from '../../lib/api/types';
  import { useResourceSync } from '../../lib/resourceSync.svelte';

  interface Props {
    wsId: string;
    servers: McpServerDetail[];
    /** On a server's own page: only its entries. Saving keeps the others. */
    server?: string;
    onsaved?: () => void;
  }
  let { wsId, servers, server, onsaved }: Props = $props();

  interface Row {
    server_id: string;
    tool_name: string;
    mode: McpToolAccess;
  }
  let rows = $state<Row[]>([]);
  const visible = $derived(server ? rows.filter((r) => r.server_id === server) : rows);
  let loading = $state(false);
  /** Failed load — inline with Retry, never the empty state. */
  let loadError = $state<string | null>(null);
  let saving = $state(false);
  // Codex UX #125: track which workspace successfully loaded and its canonical
  // snapshot so Save stays disabled on load failure, workspace switch, or clean draft.
  let loadedWsId = $state<string | null>(null);
  let baselineSnapshot = $state('');
  let loadSeq = 0;

  function serializeRows(list: Row[]): string {
    return JSON.stringify(
      list.map((r) => ({
        server_id: r.server_id,
        tool_name: r.tool_name.trim(),
        mode: r.mode,
      })),
    );
  }

  const loadedForWorkspace = $derived(loadedWsId === wsId && !loading && !loadError);
  const dirty = $derived(loadedForWorkspace && serializeRows(rows) !== baselineSnapshot);

  async function load(): Promise<void> {
    const seq = ++loadSeq;
    const targetWs = wsId;
    loading = true;
    loadedWsId = null;
    loadError = null;
    try {
      const entries = await mcpCpApi.cpAllowlist(targetWs);
      if (seq !== loadSeq || targetWs !== wsId) return;
      const nextRows = entries.map((e) => ({
        server_id: e.server_id,
        tool_name: e.tool_name ?? '',
        mode: e.mode,
      }));
      rows = nextRows;
      baselineSnapshot = serializeRows(nextRows);
      loadedWsId = targetWs;
      loadError = null;
    } catch (e) {
      if (seq === loadSeq && targetWs === wsId) {
        loadError = loadErrorText(e);
        loadedWsId = null;
      }
    } finally {
      if (seq === loadSeq && targetWs === wsId) loading = false;
    }
  }

  // The allowlist saved from another window or device (`mcp_server` covers
  // its PUT): re-read — unless this grid holds unsaved edits.
  useResourceSync({
    kinds: ['mcp_server'],
    workspaceId: () => wsId,
    refetch: () => (loadedForWorkspace && !dirty && !saving ? load() : undefined),
  });

  $effect(() => {
    void wsId;
    rows = [];
    baselineSnapshot = '';
    void load();
  });

  function addRow(): void {
    if (!loadedForWorkspace) return;
    rows = [...rows, { server_id: server ?? servers[0]?.id ?? '', tool_name: '', mode: 'allow' }];
  }
  let grid = $state<HTMLElement | null>(null);
  let addBtn = $state<HTMLButtonElement | null>(null);
  /** "github → create_issue" / "github (whole server)": names a row's controls,
   *  so a screen-reader user knows which entry a Remove button removes. */
  function rowName(r: Row): string {
    const server = servers.find((s) => s.id === r.server_id)?.name ?? 'no server';
    return r.tool_name.trim() ? `${server} → ${r.tool_name.trim()}` : `${server} (whole server)`;
  }
  /** Remove a row, then keep focus in the grid: the row now at that index, the
   *  previous one, or "Add entry" once the list is empty (WCAG 2.4.3 — the
   *  focused button was just destroyed). */
  async function removeRow(i: number): Promise<void> {
    rows = rows.filter((_, idx) => idx !== i);
    await tick();
    const next = Math.min(i, rows.length - 1);
    const target =
      next >= 0 ? grid?.querySelector<HTMLButtonElement>(`[data-remove-row="${next}"]`) : null;
    (target ?? addBtn)?.focus();
  }

  async function save(): Promise<void> {
    if (!loadedForWorkspace || !dirty || saving) return;
    const targetWs = wsId;
    const entries = rows
      .filter((r) => r.server_id)
      .map((r) => ({
        server_id: r.server_id,
        tool_name: r.tool_name.trim() || null,
        mode: r.mode,
      }));
    saving = true;
    try {
      await mcpCpApi.cpSetAllowlist(targetWs, { entries });
      toasts.success('Allowlist saved', plural(entries.length, 'entry', 'entries'));
      onsaved?.();
      if (targetWs === wsId) await load();
    } catch (e) {
      toastError('Couldn’t save the allowlist', e);
    } finally {
      saving = false;
    }
  }
</script>

<div class="al">
  <div class="bar">
    <span class="hint">
      A <strong>deny</strong> wins over an allow; leave the tool blank to cover the whole server. No
      match falls back to the server’s default tool access.
    </span>
    <span class="grow"></span>
    <button class="btn small" bind:this={addBtn} onclick={addRow} disabled={servers.length === 0 || !loadedForWorkspace}>
      <Icon name="plus" size={13} /> Add entry
    </button>
    <button
      class="btn primary small"
      onclick={() => void save()}
      disabled={saving || !dirty}
      title={!loadedForWorkspace ? 'Load the allowlist before saving' : !dirty ? 'No unsaved changes' : undefined}
    >
      {saving ? 'Saving…' : 'Save'}
    </button>
  </div>

  {#if servers.length === 0}
    <p class="muted pad">Add a server first — the allowlist scopes its tools.</p>
  {:else}
    <LoadState what="the allowlist" {loading} error={loadError} empty={visible.length === 0} onretry={() => void load()}>
      {#snippet emptyView()}
        <EmptyState icon="eye" title="No allowlist entries yet" body="Without any, each server’s default tool access applies." actionLabel="Add an entry" actionIcon="plus" actionKind="secondary" onaction={addRow} />
      {/snippet}
    <div class="grid" class:one={!!server} bind:this={grid}>
      <div class="thead">
        {#if !server}<span>Server</span>{/if}
        <span>Tool <em>(blank = whole server)</em></span>
        <span>Mode</span>
        <span></span>
      </div>
      {#each rows as r, i (i)}
        {#if !server || r.server_id === server}
        <div class="arow">
          {#if !server}
          <select bind:value={r.server_id} aria-label="Server">
            {#each servers as s (s.id)}
              <option value={s.id}>{s.name}</option>
            {/each}
          </select>
          {/if}
          <input dir="ltr" bind:value={r.tool_name} placeholder="(whole server)" class="mono" aria-label="Tool (blank = whole server)" />
          <select bind:value={r.mode} aria-label="Mode">
            <option value="allow">Allow</option>
            <option value="deny">Deny</option>
          </select>
          <button class="icon danger" data-remove-row={i} onclick={() => void removeRow(i)} title="Remove entry" aria-label="Remove entry {rowName(r)}">
            <Icon name="trash" size={14} />
          </button>
        </div>
        {/if}
      {/each}
    </div>
    </LoadState>
  {/if}
</div>

<style>
  .al {
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 14px;
    border-bottom: 1px solid var(--border);
  }
  .hint {
    font-size: var(--fs-s);
    color: var(--text-dim);
    max-width: 540px;
  }
  .grow {
    flex: 1;
  }
  .grid {
    overflow: auto;
  }
  .thead,
  .arow {
    display: grid;
    grid-template-columns: minmax(160px, 1fr) minmax(160px, 1.4fr) 110px 40px;
    align-items: center;
    gap: 8px;
    padding: 6px 14px;
  }
  .one :is(.thead, .arow) {
    grid-template-columns: minmax(160px, 1.4fr) 110px 40px;
  }
  .thead {
    border-bottom: 1px solid var(--border);
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .thead em {
    font-style: normal;
    opacity: 0.7;
  }
  .arow {
    border-bottom: 1px solid color-mix(in srgb, var(--border) 60%, transparent);
  }
  select,
  input {
    width: 100%;
    background: var(--bg);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    color: var(--text);
    padding: 6px 8px;
    font-size: var(--fs-m);
  }
  select {
    height: 32px;
  }
  .mono {
    font-family: var(--font-mono);
  }
  .icon {
    border: none;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 4px;
  }
  .icon.danger:hover {
    color: var(--danger);
  }
  .muted {
    color: var(--text-dim);
  }
  .pad {
    padding: 16px;
  }
  /* Phone: no header row; each entry stacks — server and tool on their own
     lines, then mode beside the remove button (as ToolsTab does). */
  @media (max-width: 640px) {
    .bar {
      flex-wrap: wrap;
    }
    .thead {
      display: none;
    }
    .arow,
    .one .arow {
      grid-template-columns: minmax(0, 1fr) auto;
      gap: 6px 8px;
      padding-block: 10px;
    }
    .grid:not(.one) .arow > select:first-child,
    .arow > input {
      grid-column: 1 / -1;
    }
    .icon {
      min-inline-size: 36px;
      min-block-size: 36px;
    }
  }
</style>
