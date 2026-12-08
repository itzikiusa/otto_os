<script lang="ts">
  import { announce, announceShown } from '../../lib/announce.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import Badge from '../../lib/components/Badge.svelte';
  import { plural } from '../../lib/plural';
  // Import connections from another DB tool. No file picker, no path config: the
  // daemon reads each tool's config from its own standard location. Three steps —
  //   1. pick a tool (cheap availability probe first; scan only on selection),
  //   2. scan it and preview the parsed connections (indexed, windowed, with
  //      explicit update target + endpoint diff preview),
  //   3. create/update the kept ones (keeping failed rows open with inline Retry).
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { toastError } from '../../lib/toastError';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import { buildSectionIndex, orderedSections, sectionPath } from './connectionRows';
  import {
    buildSavedConnectionIndex,
    computeSelectionSummary,
    defaultImportEnvironment,
    describeEndpointChange,
    formatEnvLabel,
    matchUniqueTarget,
    reconcileImportResults,
    summarizeParsedConnection,
    type ImportRowAction,
    type ImportRowOutcome,
  } from './importHelpers';
  import ImportTargetPicker from './ImportTargetPicker.svelte';
  import { importSources, importScan, importCreate } from '../../lib/api/client';
  import type {
    Connection,
    ConnectionKind,
    Environment,
    ImportSource,
    ImportScanResult,
    SourceStatus,
    ParsedConnection,
    ImportCreateItem,
  } from '../../lib/api/types';

  interface Props {
    /** Workspace the import endpoints are scoped to (same one the page uses). */
    wsId: string;
    onclose: () => void;
    /** Called after a successful create/update so the page can refresh its list. */
    onimported: () => void;
  }
  let { wsId, onclose, onimported }: Props = $props();

  const kindIcons: Record<ConnectionKind, IconName> = {
    ssh: 'key',
    mysql: 'db',
    postgres: 'db',
    redis: 'zap',
    mongodb: 'db',
    clickhouse: 'db',
    custom: 'terminal',
  };

  type Step = 'pick' | 'preview';
  let step = $state<Step>('pick');

  // Step 1 — tool list.
  let sources = $state<SourceStatus[]>([]);
  let loadingSources = $state(true);
  let sourcesError = $state('');
  const scanCache = new Map<ImportSource, ImportScanResult>();

  // Step 2 — scan of one tool.
  let activeSource = $state<ImportSource | null>(null);
  let activeSourceStatus = $state<SourceStatus | null>(null);
  let scanning = $state(false);
  let scanError = $state('');
  let scanSeq = 0;
  let scanPath = $state<string | null>(null);
  let warnings = $state<string[]>([]);
  let rows = $state<ParsedConnection[]>([]);
  let keep = $state<boolean[]>([]);
  let existing = $state<Connection[]>([]);
  let actions = $state<ImportRowAction[]>([]);
  let targets = $state<string[]>([]);
  /** A created row's environment: Production when its name or host reads as prod, so prod arrives guarded. */
  let envs = $state<Environment[]>([]);
  let rowOutcomes = $state<Record<number, ImportRowOutcome>>({});
  let importBanner = $state('');
  let filterQuery = $state('');
  let targetSectionId = $state('');
  let pickerRowIndex = $state<number | null>(null);

  // Step 3 — create in flight.
  let creating = $state(false);

  const sectionIdx = $derived(buildSectionIndex(connectionList.sections));
  const orderedSectionList = $derived(orderedSections(connectionList.sections));
  const connIndex = $derived(buildSavedConnectionIndex(existing));
  const hasFilter = $derived(filterQuery.trim().length > 0);

  const filteredRows = $derived.by(() => {
    const q = filterQuery.trim().toLowerCase();
    const out: { row: ParsedConnection; index: number }[] = [];
    for (let i = 0; i < rows.length; i++) {
      const r = rows[i];
      if (!q || r.name.toLowerCase().includes(q) || (r.kind ?? '').toLowerCase().includes(q) || summarizeParsedConnection(r).toLowerCase().includes(q)) {
        out.push({ row: r, index: i });
      }
    }
    return out;
  });

  const filteredIndices = $derived(filteredRows.map((x) => x.index));
  const sel = $derived(computeSelectionSummary(rows, keep, filteredIndices));

  // Window large previews so 1,000+ row imports never mount all rows at once.
  let rowsEl = $state<HTMLDivElement | null>(null);
  const lw = new ListWindow('.import-row', { min: 80, overscan: 12, rowH: 56, selfScroll: true });
  const win = $derived(lw.range(filteredRows.length));
  const visibleSlice = $derived(filteredRows.slice(win.start, win.end));
  $effect(() => {
    void visibleSlice;
    lw.measure(rowsEl, '.import-row');
  });
  $effect(() => {
    void filterQuery;
    lw.reset(rowsEl);
  });

  const activeLabel = $derived(
    sources.find((s) => s.source === activeSource)?.label ?? activeSource ?? '',
  );
  const actionableCount = $derived(
    rows.filter((r, i) => r.supported && keep[i] && (actions[i] ?? 'create') !== 'skip').length,
  );
  const missingTarget = $derived(
    rows.some((r, i) => r.supported && keep[i] && actions[i] === 'update' && !targets[i]),
  );
  const failedRowCount = $derived(
    Object.values(rowOutcomes).filter((o) => o.status === 'failed').length,
  );

  $effect(() => {
    void loadSources();
    return () => {
      scanSeq++;
    };
  });

  async function loadSources(): Promise<void> {
    loadingSources = true;
    sourcesError = '';
    try {
      sources = await importSources(wsId);
    } catch (e) {
      sourcesError = loadErrorText(e);
      sources = [];
    } finally {
      loadingSources = false;
    }
  }

  async function pick(s: SourceStatus, forceRescan = false): Promise<void> {
    if (!s.present || scanning) return;
    const seq = ++scanSeq;
    activeSource = s.source;
    activeSourceStatus = s;
    step = 'preview';
    scanning = true;
    scanError = '';
    rows = [];
    keep = [];
    warnings = [];
    rowOutcomes = {};
    importBanner = '';
    pickerRowIndex = null;
    scanPath = s.path ?? null;
    try {
      const cached = !forceRescan ? scanCache.get(s.source) : undefined;
      const [res, saved] = await Promise.all([
        cached ? Promise.resolve(cached) : importScan(wsId, s.source),
        connectionList.refresh().then(() => connectionList.rows),
      ]);
      if (seq !== scanSeq) return;
      scanCache.set(s.source, res);
      existing = saved;
      const idx = buildSavedConnectionIndex(saved);
      targets = res.connections.map((c) => matchUniqueTarget(idx, c));
      actions = res.connections.map((c, i) => (targets[i] || !c.supported ? 'skip' : 'create'));
      envs = res.connections.map(defaultImportEnvironment);
      rows = res.connections;
      scanPath = res.path ?? s.path ?? null;
      warnings = res.warnings;
      keep = res.connections.map((c) => c.supported);
    } catch (e) {
      if (seq !== scanSeq) return;
      scanError = loadErrorText(e);
    } finally {
      if (seq === scanSeq) scanning = false;
    }
  }

  function backToPick(): void {
    if (creating) return;
    scanSeq++;
    scanning = false;
    scanError = '';
    step = 'pick';
    activeSource = null;
    activeSourceStatus = null;
    rows = [];
    keep = [];
    warnings = [];
    rowOutcomes = {};
    importBanner = '';
    pickerRowIndex = null;
    scanPath = null;
    filterQuery = '';
  }

  function toggleRow(i: number): void {
    if (!rows[i]?.supported) return;
    keep[i] = !keep[i];
  }

  function selectVisible(on: boolean): void {
    const visibleSet = new Set(filteredIndices);
    keep = rows.map((c, i) => (c.supported && visibleSet.has(i) ? on : (keep[i] ?? false)));
  }

  function deselectAll(): void {
    keep = rows.map(() => false);
  }

  function mergeSavedConnections(savedOnes: readonly Connection[]): void {
    if (savedOnes.length === 0) return;
    const map = new Map(existing.map((c) => [c.id, c]));
    for (const c of savedOnes) map.set(c.id, c);
    existing = [...map.values()];
  }

  async function submitRows(onlyRowIndex?: number): Promise<void> {
    if (creating) return;
    const submittedIndices: number[] = [];
    const picked: ImportCreateItem[] = [];
    const indices = onlyRowIndex !== undefined ? [onlyRowIndex] : rows.map((_, i) => i);
    for (const i of indices) {
      const c = rows[i];
      if (!c?.supported || !c.kind) continue;
      if (onlyRowIndex === undefined && !keep[i]) continue;
      const act = actions[i] ?? 'create';
      if (act === 'skip') continue;
      if (act === 'update' && !targets[i]) continue;
      submittedIndices.push(i);
      picked.push({
        name: c.name,
        kind: c.kind,
        params: c.params,
        action: act,
        ...(act === 'update' ? { target_id: targets[i] } : { environment: envs[i] ?? 'dev' }),
      });
    }
    if (picked.length === 0) {
      toasts.info('Nothing selected', 'Pick at least one connection to import.');
      return;
    }
    creating = true;
    try {
      const res = await importCreate(wsId, { connections: picked, section_id: targetSectionId || null });
      const batchOutcomes = reconcileImportResults(rows, submittedIndices, actions, res);
      const nextOutcomes: Record<number, ImportRowOutcome> = { ...rowOutcomes };
      const nextKeep = [...keep];
      for (const [idx, outcome] of batchOutcomes.entries()) {
        nextOutcomes[idx] = outcome;
        if (outcome.status === 'created' || outcome.status === 'updated') {
          nextKeep[idx] = false;
        } else if (outcome.status === 'failed') {
          nextKeep[idx] = true;
        }
      }
      rowOutcomes = nextOutcomes;
      keep = nextKeep;
      mergeSavedConnections([...res.created, ...res.updated]);

      const made = res.created.length + res.updated.length;
      if (made > 0) onimported();

      const remainingFailed = Object.values(nextOutcomes).filter((o) => o.status === 'failed').length;
      if (res.failed.length > 0 || remainingFailed > 0) {
        importBanner = made > 0
          ? `${made} imported; ${remainingFailed} couldn’t be imported. Review the errors below and retry.`
          : `Couldn’t import ${plural(remainingFailed, 'connection')}. Review the errors below and retry.`;
        return;
      }

      if (made > 0) {
        toasts.success(
          `Imported ${made}`,
          `${res.created.length} created, ${res.updated.length} updated, ${res.skipped.length} skipped. Existing passwords are retained on updates.`,
        );
      } else {
        toasts.info('Nothing imported');
      }
      onclose();
    } catch (e) {
      toastError('Couldn’t import the connections', e);
    } finally {
      creating = false;
    }
  }

  function close(): void {
    if (creating) return;
    onclose();
  }

  $effect(() => { if (loadingSources) announce('Looking for installed tools…'); });
  $effect(() => { if (sourcesError) announce(`Couldn’t look for installed tools. ${sourcesError}`, { assertive: true }); });
  $effect(() => { if (scanning) announce(`Scanning ${activeLabel}…`); });
  $effect(() => { if (scanError) announce(`Couldn’t scan ${activeLabel}. ${scanError}`, { assertive: true }); });
</script>

<Modal title="Import connections" width={640} onclose={close}>
  {#if step === 'pick'}
    <div class="imp">
      <p class="imp-hint">
        Otto reads each tool’s config from its standard location on this machine — no
        file to pick. Choose a tool to scan its saved connections. Passwords are never
        imported; you set those after.
      </p>

      {#if loadingSources}
        <div class="imp-loading">
          <div class="indeterminate" role="progressbar" aria-label="Looking for installed tools"></div>
          <span class="imp-loading-text">Looking for installed tools…</span>
        </div>
      {:else if sourcesError}
        <LoadState variant="compact" what="installed tools" error={sourcesError} empty onretry={() => void loadSources()} />
      {:else}
        <div class="tool-grid">
          {#each sources as s (s.source)}
            <button
              class="tool"
              class:present={s.present}
              disabled={!s.present}
              onclick={() => void pick(s)}
              aria-label={s.present
                ? (s.count != null ? `${s.label} — ${s.count} connections found` : `${s.label} — found on this machine`)
                : `${s.label} — not found`}
            >
              <span class="tool-icon"><Icon name="plug" size={16} /></span>
              <span class="tool-body">
                <span class="tool-name">{s.label}</span>
                <span class="tool-sub" class:found={s.present}>
                  {#if s.present}
                    {s.count != null ? `${plural(s.count, 'connection')} found` : 'Available — click to scan'}
                  {:else}
                    Not found
                  {/if}
                </span>
              </span>
              {#if s.present}
                <span class="tool-caret"><Icon name="chevronRight" size={13} /></span>
              {/if}
            </button>
          {/each}
        </div>
        {#if sources.every((s) => !s.present)}
          <p class="imp-empty">
            None of the supported tools were found on this machine. Install one (and add a
            connection in it) to import from here.
          </p>
        {/if}
      {/if}
    </div>
  {:else}
    <div class="imp">
      <div class="prev-head">
        <button class="btn small" onclick={backToPick} disabled={creating}>
          <Icon name="chevronLeft" size={12} /> Back
        </button>
        <span class="prev-title">{activeLabel}</span>
        {#if scanPath}
          <span class="prev-path mono ellipsis" title={scanPath}>read from {scanPath}</span>
        {/if}
      </div>

      {#if scanning}
        <div class="imp-loading">
          <div class="indeterminate" role="progressbar" aria-label="Scanning {activeLabel}"></div>
          <span class="imp-loading-text">Scanning {activeLabel}…</span>
        </div>
      {:else if scanError}
        <LoadState
          variant="compact"
          what={`connections from ${activeLabel}`}
          error={scanError}
          empty
          onretry={() => activeSourceStatus && void pick(activeSourceStatus, true)}
        />
      {:else}
        {#if importBanner}
          <div class="prev-err-banner" use:announceShown={{ text: importBanner, assertive: true }}>
            <Icon name="warning" size={13} />
            <span>{importBanner}</span>
          </div>
        {/if}
        {#if warnings.length > 0}
          <div class="prev-warn">
            {#each warnings as w, i (i)}
              <div class="prev-warn-line"><Icon name="info" size={12} /> {w}</div>
            {/each}
          </div>
        {/if}

        {#if rows.length === 0}
          <p class="imp-empty">No connections were found in {activeLabel}.</p>
        {:else}
          <div class="prev-filters">
            <input
              type="search"
              class="input prev-filter-input"
              bind:value={filterQuery}
              placeholder="Filter connections…"
              aria-label="Filter scanned connections"
              spellcheck="false"
              dir="auto"
            />
            {#if orderedSectionList.length > 0}
              <label class="prev-section">
                <span>Import into</span>
                <select aria-label="Target section for imported connections" bind:value={targetSectionId} disabled={creating}>
                  <option value="">Ungrouped</option>
                  {#each orderedSectionList as sec (sec.id)}
                    <option value={sec.id}>{sectionPath(connectionList.sections, sec.id)}</option>
                  {/each}
                </select>
              </label>
            {/if}
          </div>

          <div class="prev-toolbar">
            <span class="prev-count">
              {sel.selectedCount} of {sel.selectableCount} selected{#if hasFilter} · {filteredRows.length} shown{#if sel.hiddenSelectedCount > 0} ({sel.hiddenSelectedCount} hidden){/if}{/if}
            </span>
            <span class="grow"></span>
            <button
              class="link-btn"
              disabled={sel.visibleSelectableCount === 0 || sel.allVisibleSelected || creating}
              onclick={() => selectVisible(true)}
            >
              {hasFilter ? 'Select visible' : 'Select all'}
            </button>
            {#if hasFilter}
              <span class="dot-sep">·</span>
              <button
                class="link-btn"
                disabled={sel.visibleSelectedCount === 0 || creating}
                onclick={() => selectVisible(false)}
              >
                Deselect visible
              </button>
            {/if}
            <span class="dot-sep">·</span>
            <button
              class="link-btn"
              disabled={sel.selectedCount === 0 || creating}
              onclick={deselectAll}
            >
              Deselect all
            </button>
          </div>

          <div class="rows" role="list" bind:this={rowsEl} bind:clientHeight={lw.viewH} onscroll={lw.onscroll}>
            {#if filteredRows.length === 0}
              <p class="imp-empty rows-empty">No scanned connections match “{filterQuery.trim()}”.</p>
            {:else}
            {#if win.top}<div class="lw-spacer" aria-hidden="true" style="height:{win.top}px"></div>{/if}
            {#each visibleSlice as { row: c, index: i } (c.name + i)}
              {@const outcome = rowOutcomes[i]}
              {@const chosenTarget = targets[i] ? connIndex.byId.get(targets[i]) : undefined}
              {@const diff = actions[i] === 'update' && chosenTarget
                ? describeEndpointChange(chosenTarget, c, targetSectionId, sectionIdx.paths, connectionList.sections)
                : null}
              {@const hasUpdateTargets = c.kind ? connIndex.byKind.has(c.kind) : false}
              <div class="import-row" class:disabled={!c.supported} class:failed={outcome?.status === 'failed'} role="listitem">
                <div class="row-top">
                  <input
                    type="checkbox"
                    class="row-check"
                    checked={Boolean(keep[i])}
                    disabled={!c.supported || creating}
                    onchange={() => toggleRow(i)}
                    aria-label={`Import ${c.name}`}
                  />
                  <span class="row-kind" title={c.kind ?? 'unsupported'}>
                    <Icon name={c.kind ? kindIcons[c.kind] : 'plug'} size={13} />
                  </span>
                  <span class="row-main">
                    <span class="row-name ellipsis">{c.name}</span>
                    {#if summarizeParsedConnection(c)}
                      <span class="row-desc mono ellipsis">{summarizeParsedConnection(c)}</span>
                    {/if}
                  </span>
                  <span class="grow"></span>
                  {#if c.supported}
                    <select aria-label={`Action for ${c.name}`} bind:value={actions[i]} disabled={!keep[i] || creating}>
                      <option value="create">Create new</option>
                      <option value="skip">Skip</option>
                      <option value="update" disabled={!hasUpdateTargets}>Update existing</option>
                    </select>
                    {#if actions[i] === 'create'}
                      <select class="env-select" class:prod={envs[i] === 'prod'} aria-label={`Environment for ${c.name}`} bind:value={envs[i]} disabled={!keep[i] || creating}>
                        {#each ['dev', 'staging', 'prod'] as const as env (env)}<option value={env}>{formatEnvLabel(env)}</option>{/each}
                      </select>
                    {/if}
                    {#if actions[i] === 'update'}
                      <button
                        type="button"
                        class="btn small target-btn"
                        disabled={!keep[i] || creating}
                        onclick={() => (pickerRowIndex = i)}
                        aria-label={`Choose saved connection to update for ${c.name}`}
                      >
                        {#if diff}
                          <span class="ellipsis">{diff.targetName}</span>
                          <span class="env-tag" class:prod={diff.environment === 'prod'} class:staging={diff.environment === 'staging'}>{diff.envLabel}</span>
                        {:else}
                          Choose target…
                        {/if}
                      </button>
                    {/if}
                    {#if c.kind}<Badge variant="outline" label={c.kind} />{/if}
                    {#if c.needs_password}
                      <Badge tone="warn" label="Needs password" title="No password was imported — set it before connecting" />
                    {/if}
                    {#if outcome?.status === 'created'}
                      <Badge tone="ok" label="Created" />
                    {:else if outcome?.status === 'updated'}
                      <Badge tone="ok" label="Updated" />
                    {/if}
                  {:else}
                    <Badge label={c.note ?? 'Not supported'} title={c.note ?? 'Not supported'} />
                  {/if}
                </div>
                {#if diff}
                  <div class="row-sub mono ellipsis">
                    Updating <strong>{diff.targetName}</strong> ({diff.envLabel} · {diff.currentSection}):
                    {diff.endpointChanged ? `${diff.currentEndpoint} → ${diff.nextEndpoint}` : `${diff.currentEndpoint} (endpoint unchanged)`}
                    {#if diff.sectionChanged} · section → {diff.nextSection}{/if}
                  </div>
                {/if}
                {#if outcome?.status === 'failed'}
                  <div class="row-err">
                    <span class="row-err-msg">{outcome.error || 'Import failed'}</span>
                    <button type="button" class="btn small" disabled={creating} onclick={() => void submitRows(i)}>Retry</button><!-- ui-guards: allow — per-row import retry -->
                  </div>
                {/if}
              </div>
            {/each}
            {#if win.bottom}<div class="lw-spacer" aria-hidden="true" style="height:{win.bottom}px"></div>{/if}
            {/if}
          </div>

          <p class="imp-note">
            <Icon name="key" size={12} /> Passwords are never imported — set them on each
            connection before connecting.
          </p>
        {/if}
      {/if}
    </div>
  {/if}

  {#snippet footer()}
    {#if step === 'pick'}
      <button class="btn" onclick={close}>Cancel</button>
    {:else}
      <button class="btn" onclick={close} disabled={creating}>Close</button>
      <button
        class="btn primary"
        onclick={() => void submitRows()}
        disabled={creating || scanning || !!scanError || actionableCount === 0 || missingTarget}
        title={missingTarget
          ? 'Choose which connection to update for every "Update existing" row'
          : actionableCount === 0 && !scanning
            ? 'Select at least one connection to create or update'
            : undefined}
      >
        {creating ? 'Importing…' : failedRowCount > 0 ? `Retry ${actionableCount} selected` : `Import ${actionableCount} selected`}<!-- ui-guards: allow — batch retry of failed import rows -->
      </button>
    {/if}
  {/snippet}
</Modal>

{#if pickerRowIndex !== null && rows[pickerRowIndex]?.kind}
  {@const pickerRow = rows[pickerRowIndex]}
  {@const candidates = pickerRow.kind ? (connIndex.byKind.get(pickerRow.kind) ?? []) : []}
  <ImportTargetPicker
    imported={pickerRow}
    {candidates}
    selectedId={targets[pickerRowIndex] ?? ''}
    {targetSectionId}
    sectionPaths={sectionIdx.paths}
    sections={connectionList.sections}
    onpick={(id) => {
      if (pickerRowIndex !== null) targets[pickerRowIndex] = id;
      pickerRowIndex = null;
    }}
    onclose={() => (pickerRowIndex = null)}
  />
{/if}

<style>
  .imp { display: flex; flex-direction: column; gap: 12px; }
  .imp-hint { margin: 0; font-size: var(--fs-s); color: var(--text-dim); line-height: 1.5; }
  .imp-empty { margin: 0; font-size: var(--fs-s); color: var(--text-dim); font-style: italic; line-height: 1.5; }
  .tool-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; }
  .tool {
    display: flex; align-items: center; gap: 10px; padding: 10px 12px;
    border: 1px solid var(--border); border-radius: var(--radius-m);
    background: var(--surface-2); color: var(--text); cursor: pointer; text-align: start;
    transition: border-color var(--dur-fast) ease-out, background var(--dur-fast) ease-out;
  }
  .tool:disabled { opacity: var(--disabled-opacity); cursor: not-allowed; }
  .tool.present:hover { border-color: var(--accent); background: color-mix(in srgb, var(--accent) 8%, var(--surface-2)); }
  .tool-icon { width: 30px; height: 30px; flex-shrink: 0; border-radius: var(--radius-s); display: grid; place-items: center; background: var(--accent-soft); color: var(--accent-text); }
  .tool-body { display: flex; flex-direction: column; gap: 2px; min-width: 0; flex: 1; }
  .tool-name { font-size: var(--fs-m); font-weight: 600; }
  .tool-sub { font-size: var(--fs-xs); color: var(--text-dim); }
  .tool-sub.found { color: var(--accent-text); }
  .tool-caret { color: var(--text-dim); flex-shrink: 0; }
  .imp-loading { display: flex; flex-direction: column; gap: 8px; padding: 8px 0; }
  .imp-loading-text { font-size: var(--fs-s); color: var(--text-dim); }
  .prev-head { display: flex; align-items: center; gap: 10px; min-width: 0; }
  .prev-title { font-size: var(--fs-m); font-weight: 600; }
  .prev-path { font-size: var(--fs-xs); color: var(--text-dim); min-width: 0; flex: 0 1 auto; }
  .prev-err-banner {
    display: flex; align-items: center; gap: 6px; padding: 8px 10px;
    border-radius: var(--radius-s); background: var(--danger-soft); color: var(--danger); font-size: var(--fs-s);
  }
  .prev-warn { display: flex; flex-direction: column; gap: 4px; padding: 8px 10px; border-radius: var(--radius-s); background: color-mix(in srgb, var(--warning) 10%, transparent); }
  .prev-warn-line { display: flex; align-items: center; gap: 6px; font-size: var(--fs-s); color: var(--warning); line-height: 1.4; }
  .prev-filters { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); }
  .prev-filter-input { flex: 1 1 180px; min-width: 0; }
  .prev-section { display: inline-flex; align-items: center; gap: var(--sp-2); font-size: var(--fs-xs); color: var(--text-dim); }
  .prev-section select { max-width: 190px; }
  .rows-empty { padding: var(--sp-4); }
  .prev-toolbar { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .prev-count { font-size: var(--fs-s); color: var(--text-dim); }
  .dot-sep { color: var(--text-dim); font-size: var(--fs-xs); }
  .link-btn { border: none; background: transparent; color: var(--accent-text); font-size: var(--fs-s); cursor: pointer; padding: 2px 4px; border-radius: var(--radius-s); }
  .link-btn:hover:not(:disabled) { text-decoration: underline; }
  .link-btn:disabled { color: var(--text-dim); opacity: var(--disabled-opacity); cursor: default; }
  .rows { display: flex; flex-direction: column; gap: 1px; max-height: 46vh; overflow-y: auto; border: 1px solid var(--border); border-radius: var(--radius-s); }
  .import-row { display: flex; flex-direction: column; gap: 4px; padding: 8px 10px; }
  .import-row:hover:not(.disabled) { background: var(--hover); }
  .import-row.disabled { cursor: not-allowed; opacity: var(--disabled-opacity); }
  .import-row.failed { background: color-mix(in srgb, var(--danger) 6%, transparent); }
  .row-top { display: flex; align-items: center; gap: 8px; min-width: 0; }
  .row-check { flex-shrink: 0; accent-color: var(--accent); width: 15px; height: 15px; }
  .row-kind { width: 22px; height: 22px; flex-shrink: 0; border-radius: var(--radius-s); display: grid; place-items: center; background: var(--accent-soft); color: var(--accent-text); }
  .import-row.disabled .row-kind { background: var(--surface-2); color: var(--text-dim); }
  .row-main { display: flex; flex-direction: column; gap: 1px; min-width: 0; }
  .row-name { font-size: var(--fs-m); font-weight: 600; }
  .row-desc { font-size: var(--fs-xs); color: var(--text-dim); }
  .target-btn { max-width: 190px; min-width: 0; display: inline-flex; align-items: center; gap: 4px; }
  .env-tag { flex-shrink: 0; padding: 0 var(--sp-1); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text-dim); font-size: var(--fs-xs); font-weight: 600; }
  .env-select.prod { color: var(--danger); }
  .env-tag.prod { background: var(--danger-soft); color: var(--danger); }
  .env-tag.staging { background: var(--warning-soft); color: var(--warning); }
  .row-sub { padding-inline-start: 52px; font-size: var(--fs-xs); color: var(--text-dim); }
  .row-err { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); padding-inline-start: 52px; font-size: var(--fs-xs); color: var(--danger); }
  .row-err-msg { min-width: 0; flex: 1; }
  .ellipsis { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .imp-note { margin: 0; display: flex; align-items: center; gap: 6px; font-size: var(--fs-xs); color: var(--text-dim); }
  .grow { flex: 1; }
  @media (max-width: 640px) { .tool-grid { grid-template-columns: 1fr; } }
</style>
