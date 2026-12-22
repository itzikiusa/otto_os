<script lang="ts">
  // Superset-style dashboards: pick/create/rename/delete a dashboard, set an
  // auto-refresh cadence, and render its widgets in a responsive grid. New
  // widgets are added from a query result via the "Add widget" sheet.
  import Icon from '../../lib/components/Icon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import WidgetCard from './WidgetCard.svelte';
  import { database } from '../../lib/stores/database.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import type { DbViz, DbWidget } from '../../lib/api/types';
  import { isDbKind } from '../../lib/stores/database/model';

  const canEdit = $derived(ws.myRole !== 'viewer');
  const dashboard = $derived(database.selectedDashboard);
  const widgets = $derived(database.widgetsForSelectedDashboard());

  const REFRESH_OPTS: { label: string; secs: number | null }[] = [
    { label: 'Off', secs: null },
    { label: '10s', secs: 10 },
    { label: '30s', secs: 30 },
    { label: '1m', secs: 60 },
    { label: '5m', secs: 300 },
  ];

  let destroyed = false;
  let confirming = false;
  $effect(() => () => { destroyed = true; });

  async function newDashboard(): Promise<void> {
    if ((typeof confirming === 'boolean' && confirming) || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetWs = ws.currentId;
    confirming = true;
    try {
      const name = await confirmer.promptText('Dashboard name', {
        title: 'New dashboard',
        confirmLabel: 'Create',
      });
      if (!name || (typeof destroyed === 'boolean' && destroyed) || ws.currentId !== targetWs) return;
      await database.createDashboard(name);
    } finally {
      confirming = false;
    }
  }
  async function rename(): Promise<void> {
    if (!dashboard || (typeof confirming === 'boolean' && confirming) || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetId = dashboard.id;
    const prevName = dashboard.name;
    const targetWs = ws.currentId;
    confirming = true;
    try {
      const name = await confirmer.promptText('Rename dashboard', {
        title: 'Rename dashboard',
        confirmLabel: 'Rename',
        initial: prevName,
      });
      if (!name || name === prevName || (typeof destroyed === 'boolean' && destroyed) || ws.currentId !== targetWs || dashboard?.id !== targetId) return;
      await database.renameDashboard(targetId, name);
    } finally {
      confirming = false;
    }
  }
  async function remove(): Promise<void> {
    if (!dashboard || (typeof confirming === 'boolean' && confirming) || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetId = dashboard.id;
    const targetName = dashboard.name;
    const targetWs = ws.currentId;
    confirming = true;
    try {
      if (await confirmer.ask(`Delete dashboard “${targetName}” and its widgets?`, { title: 'Delete dashboard', confirmLabel: 'Delete', danger: true })) {
        if ((typeof destroyed === 'boolean' && destroyed) || ws.currentId !== targetWs || dashboard?.id !== targetId) return;
        await database.deleteDashboard(targetId);
      }
    } finally {
      confirming = false;
    }
  }

  // ── Add / edit widget sheet (same form; `editing` switches the save path) ──
  let adding = $state(false);
  let editing = $state.raw<DbWidget | null>(null);
  let wTitle = $state('');
  let wStatement = $state('');
  let wViz = $state<DbViz>('table');
  let wX = $state('');
  let wY = $state('');
  let saving = $state(false);
  let wConn = $state(''); // a NEW widget's connection: the focused one, or the user's pick

  function openAdd(): void {
    // Seed from the active query tab so "save this result as a widget" is one step.
    const t = database.tab;
    wStatement = t.statement;
    wTitle = t.name && t.name !== 'Query' ? t.name : '';
    wX = t.result?.columns[0]?.name ?? '';
    wY = t.result?.columns[1]?.name ?? '';
    wViz = 'table';
    wConn = database.selectedConnId ?? '';
    editing = null;
    adding = true;
  }

  function openEdit(w: DbWidget): void {
    wTitle = w.title;
    wStatement = w.statement;
    wViz = w.viz;
    wX = w.mapping.x ?? w.mapping.category ?? '';
    wY = w.mapping.y?.[0] ?? w.mapping.value ?? '';
    editing = w;
    adding = true;
  }

  // The connection the edited widget runs on (fixed at creation — shown so a
  // widget silently bound to the "wrong" focused connection is at least visible).
  const editingConnName = $derived.by(() => {
    const w = editing;
    if (!w) return null;
    return database.connections.find((c) => c.id === w.connection_id)?.name ?? w.connection_id;
  });

  const VIZ: DbViz[] = ['table', 'number', 'line', 'bar', 'area', 'pie'];
  const needsAxes = $derived(wViz === 'line' || wViz === 'bar' || wViz === 'area');
  // Axis options: Add seeds from the active Query tab (its result IS the seeded
  // statement); Edit offers the widget's OWN last-run columns — the Query tab
  // may hold an unrelated result. A widget maps axes by column NAME, so the
  // option set is the distinct names — a join result (`SELECT * … JOIN …`)
  // repeats `id`, and a duplicate would also be a duplicate `{#each}` key,
  // which throws and blanks the sheet.
  const resultColNames = $derived.by(() => {
    const w = editing;
    if (w) return database.dash.widgetColumns[w.id] ?? [];
    return [...new Set((database.tab.result?.columns ?? []).map((c) => c.name))];
  });
  const addBlocked = $derived(!editing && !wConn);

  async function saveWidget(): Promise<void> {
    if (!dashboard || addBlocked || !wTitle.trim() || !wStatement.trim()) return;
    saving = true;
    const mapping = {
      x: wX || undefined,
      y: wY ? [wY] : undefined,
      category: wViz === 'pie' ? wX || undefined : undefined,
      value: wViz === 'number' ? wY || undefined : undefined,
    };
    try {
      if (editing) {
        // updateWidget swaps the store's widget object, which re-runs the tile's
        // query via WidgetCard's $effect — no explicit refresh needed here. A
        // rejected (write verb) or failed save returns null and has already
        // toasted: keep the sheet open so the edit isn't lost.
        const w = await database.updateWidget(editing.id, {
          title: wTitle.trim(),
          statement: wStatement.trim(),
          viz: wViz,
          mapping,
        });
        if (w) {
          adding = false;
          editing = null;
        }
        return;
      }
      const w = await database.createWidget({
        title: wTitle.trim(),
        statement: wStatement.trim(),
        viz: wViz,
        mapping,
        dashboard_id: dashboard.id,
        connection_id: wConn,
      });
      if (w) adding = false;
    } finally {
      saving = false;
    }
  }
</script>

<div class="dash">
  <div class="dash-bar">
    <select
      class="input dash-pick"
      value={dashboard?.id ?? ''}
      onchange={(e) => (database.selectedDashboardId = (e.currentTarget as HTMLSelectElement).value || null)}
      disabled={database.dashboards.length === 0}
      aria-label="Dashboard"
    >
      {#if database.dashboards.length === 0}
        <option value="">
          {database.dashboardsLoading ? 'Loading dashboards…' : database.dashboardsError ? 'Couldn’t load dashboards' : 'No dashboards'}
        </option>
      {/if}
      {#each database.dashboards as d (d.id)}
        <option value={d.id}>{d.name}</option>
      {/each}
    </select>

    {#if canEdit && database.dashboards.length > 0}
      <button class="btn small" onclick={newDashboard}><Icon name="plus" size={12} />New</button>
    {/if}

    {#if dashboard}
      {#if canEdit}
        <button class="icon-btn" onclick={rename} title="Rename" aria-label="Rename dashboard"><Icon name="edit" size={13} /></button>
        <button class="icon-btn" onclick={remove} title="Delete" aria-label="Delete dashboard"><Icon name="trash" size={13} /></button>
      {/if}
      <span class="grow"></span>
      <div class="refresh-pick">
        <Icon name="refresh" size={12} />
        <select aria-label="Auto-refresh interval"
          class="input"
          value={String(dashboard.refresh_secs ?? '')}
          onchange={(e) => {
            const v = (e.currentTarget as HTMLSelectElement).value;
            void database.setDashboardRefresh(dashboard.id, v === '' ? null : Number(v));
          }}
        >
          {#each REFRESH_OPTS as o (o.label)}
            <option value={o.secs == null ? '' : String(o.secs)}>{o.label}</option>
          {/each}
        </select>
      </div>
      {#if canEdit}
        <button class="btn small primary" onclick={openAdd}><Icon name="plus" size={12} />Add widget</button>
      {/if}
    {/if}
  </div>

  {#if database.dash.removedDashboardName}
    <Notice title="Dashboard deleted" ondismiss={() => (database.dash.removedDashboardName = null)} dismissLabel="Dismiss the deleted-dashboard notice">
      “{database.dash.removedDashboardName}” was deleted on another device.
    </Notice>
  {/if}

  <LoadState
    what="dashboards"
    variant="page"
    loading={database.dashboardsLoading}
    error={database.dashboardsError}
    empty={database.dashboards.length === 0}
    onretry={() => void database.loadDashboards()}
  >
    {#snippet emptyView()}
      <EmptyState
        icon="grid"
        title="No dashboards yet"
        body="Create a dashboard, then add widgets from your query results to build live charts."
        actionLabel={canEdit ? 'New dashboard' : undefined}
        onaction={canEdit ? newDashboard : undefined}
      />
    {/snippet}
    {#if dashboard && widgets.length === 0}
      <EmptyState
        icon="box"
        title="No widgets"
        body="Run a query in the Query tab, then click “Add widget” to chart it here."
        actionLabel={canEdit ? 'Add widget' : undefined}
        onaction={canEdit ? openAdd : undefined}
      />
    {:else if dashboard}
      <div class="widget-grid">
        {#each widgets as w (w.id)}
          <WidgetCard widget={w} refreshSecs={dashboard.refresh_secs} onedit={canEdit ? openEdit : undefined} />
        {/each}
      </div>
    {/if}
  </LoadState>
</div>

{#if adding}
  <Modal title={editing ? 'Edit widget' : 'Add widget'} width={520} onclose={() => (adding = false)}>
    <div class="field">
      <label for="w-title">Title</label>
      <input dir="auto" id="w-title" class="input" bind:value={wTitle} placeholder="Daily signups" />
    </div>
    {#if editing}
      <p class="conn-note" title={editing.connection_id}>
        Runs on connection <strong>{editingConnName}</strong> (set at creation).
      </p>
    {:else}
      <div class="field">
        <label for="w-conn">Connection</label>
        <select id="w-conn" class="input" bind:value={wConn}>
          {#if !wConn}<option value="">Choose a connection…</option>{/if}
          {#each database.connections.filter((c) => isDbKind(c.kind)) as c (c.id)}<option value={c.id}>{c.name}</option>{/each}
        </select>
      </div>
    {/if}
    <div class="field">
      <label for="w-stmt">Statement</label>
      <textarea dir="ltr" id="w-stmt" class="input mono grow" style:--min-rows={8} bind:value={wStatement} spellcheck="false"></textarea>
    </div>
    <div class="field">
      <span class="field-label" id="w-viz-label">Visualization</span>
      <div class="viz-row" role="group" aria-labelledby="w-viz-label">
        {#each VIZ as v (v)}
          <button type="button" class="viz-chip" class:selected={wViz === v} aria-pressed={wViz === v} onclick={() => (wViz = v)}>{v}</button>
        {/each}
      </div>
    </div>
    {#if needsAxes || wViz === 'pie' || wViz === 'number'}
      <div class="field-row">
        {#if needsAxes || wViz === 'pie'}
          <div class="field grow">
            <label for="w-x">{wViz === 'pie' ? 'Category' : 'X axis'}</label>
            <select id="w-x" class="input" bind:value={wX}>
              <option value="">(auto)</option>
              {#if wX && !resultColNames.includes(wX)}<option value={wX}>{wX}</option>{/if}
              {#each resultColNames as name (name)}<option value={name}>{name}</option>{/each}
            </select>
          </div>
        {/if}
        <div class="field grow">
          <label for="w-y">{wViz === 'number' ? 'Value' : wViz === 'pie' ? 'Value' : 'Y series'}</label>
          <select id="w-y" class="input" bind:value={wY}>
            <option value="">(auto)</option>
            {#if wY && !resultColNames.includes(wY)}<option value={wY}>{wY}</option>{/if}
            {#each resultColNames as name (name)}<option value={name}>{name}</option>{/each}
          </select>
        </div>
      </div>
      {#if resultColNames.length === 0}
        <p class="axes-hint">
          {editing
            ? 'Columns come from this widget’s last run. Refresh it once to map specific columns; otherwise columns are auto-detected.'
            : 'Run the query once in the Query tab to map specific columns; otherwise columns are auto-detected.'}
        </p>
      {:else if editing}
        <p class="axes-hint">Columns come from this widget’s last run.</p>
      {/if}
    {/if}
    {#snippet footer()}
      <button class="btn" onclick={() => (adding = false)}>Cancel</button>
      <button
        class="btn primary"
        disabled={saving || addBlocked || !wTitle.trim() || !wStatement.trim()}
        title={addBlocked ? 'Choose a connection first' : undefined}
        onclick={saveWidget}
      >
        {saving ? 'Saving…' : editing ? 'Save' : 'Add widget'}
      </button>
    {/snippet}
  </Modal>
{/if}

<style>
  .dash {
    height: 100%;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .dash-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 0 0 12px;
    flex-wrap: wrap;
  }
  .dash-pick {
    min-width: 180px;
    max-width: 260px;
  }
  .refresh-pick {
    display: flex;
    align-items: center;
    gap: 4px;
    color: var(--text-dim);
  }
  .refresh-pick .input {
    width: 72px;
  }
  .widget-grid {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(300px, 1fr));
    gap: 14px;
    align-content: start;
    padding-bottom: 16px;
  }
  .viz-row {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .viz-chip {
    height: 24px;
    padding: 0 10px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: var(--surface-2);
    font-size: var(--fs-s);
    color: var(--text-dim);
    cursor: pointer;
    text-transform: capitalize;
  }
  .viz-chip.selected {
    background: var(--accent-soft);
    border-color: var(--accent-line);
    color: var(--accent-text);
    font-weight: 500;
  }
  .field-row {
    display: flex;
    gap: 12px;
  }
  .conn-note {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    margin: 0 0 10px;
  }
  .axes-hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    margin: 0 0 8px;
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
</style>
