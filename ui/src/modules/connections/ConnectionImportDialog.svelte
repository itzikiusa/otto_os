<script lang="ts">
  import { announce, announceShown } from '../../lib/announce.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import Badge from '../../lib/components/Badge.svelte';
  import { plural } from '../../lib/plural';
  // Import connections from another DB tool. The daemon reads each tool's config
  // from its own standard location, or parses a file the person picks (Navicat
  // .ncx, an Otto export, RedisInsight, a copied tool config). Steps —
  //   1. pick a tool or a file (cheap availability probe first; scan on selection),
  //   2. scan it and preview the parsed connections (indexed, windowed, with
  //      explicit update target + endpoint diff preview, and which passwords
  //      go to the Keychain),
  //   3. create/update the kept ones (keeping failed rows open with inline Retry),
  //   4. when created profiles still lack a password, ask for them in place.
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { toastError } from '../../lib/toastError';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { brokers } from '../../lib/stores/brokers.svelte';
  import { engineGlyph } from '../../lib/database/engineGlyph';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import { buildSectionIndex, orderedSections, sectionPath } from './connectionRows';
  import {
    brokerClusterToTarget, buildImportItem, buildSavedConnectionIndex,
    computeSelectionSummary, defaultImportEnvironment, describeEndpointChange,
    folderSections, formatEnvLabel, matchUniqueTarget, reconcileImportResults,
    stillNeedsPassword, summarizeParsedConnection,
    type ImportRowAction, type ImportRowOutcome, type ImportTargetProfile,
  } from './importHelpers';
  import ImportTargetPicker from './ImportTargetPicker.svelte';
  import ImportPasswordsStep, { type PasswordPromptRow } from './ImportPasswordsStep.svelte';
  import { api, importSources, importScan, importCreate } from '../../lib/api/client';
  import type {
    ConnectionSection, Environment, ImportConnectionKind, ImportCreateItem,
    ImportScanResult, ImportSource, ParsedConnection, SourceStatus,
  } from '../../lib/api/types';

  const MAX_FILE_BYTES = 8 * 1024 * 1024;
  interface Props { wsId: string; onclose: () => void; onimported: () => void; }
  let { wsId, onclose, onimported }: Props = $props();

  const kindIcons: Record<ImportConnectionKind, IconName> = {
    ssh: 'key', mysql: 'db', postgres: 'db', redis: 'zap',
    mongodb: 'db', clickhouse: 'db', custom: 'terminal', kafka: engineGlyph('kafka'),
  };

  type Step = 'pick' | 'preview' | 'passwords';
  let step = $state<Step>('pick');

  // Step 1 — tool list.
  let sources = $state.raw<SourceStatus[]>([]);
  let loadingSources = $state(true);
  let sourcesError = $state('');
  const scanCache = new Map<ImportSource, ImportScanResult>();

  // Step 2 — scan of one tool or a picked file.
  let activeSource = $state.raw<ImportSource | null>(null);
  let activeSourceStatus = $state.raw<SourceStatus | null>(null);
  let fileName = $state<string | null>(null);
  let fileInput = $state<HTMLInputElement | null>(null);
  let retryLoad: (() => Promise<ImportScanResult>) | null = null;
  /** Save the passwords a file carries (Navicat, Otto, RedisInsight) in the Keychain. */
  let savePasswords = $state(true);
  /** Recreate the source's folders as sections under the target section. */
  let keepFolders = $state(true);
  /** Sections this dialog created, so a retry reuses them before the list refreshes. */
  const createdSections: ConnectionSection[] = [];
  let scanning = $state(false);
  let scanError = $state('');
  let scanSeq = 0;
  let scanPath = $state<string | null>(null);
  let warnings = $state.raw<string[]>([]);
  let rows = $state.raw<ParsedConnection[]>([]);
  let keep = $state<boolean[]>([]);
  let existing = $state.raw<ImportTargetProfile[]>([]);
  let actions = $state<ImportRowAction[]>([]);
  let targets = $state<string[]>([]);
  /** A created row's environment: Production when its name or host reads as prod, so prod arrives guarded. */
  let envs = $state<Environment[]>([]);
  let rowOutcomes = $state.raw<Record<number, ImportRowOutcome>>({});
  let importBanner = $state('');
  let filterQuery = $state('');
  let targetSectionId = $state('');
  let pickerRowIndex = $state<number | null>(null);

  // Step 3 — create in flight.
  let creating = $state(false);

  // Step 4 — created profiles that still need a password.
  let pwRows = $state.raw<PasswordPromptRow[]>([]);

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
    fileName ?? sources.find((s) => s.source === activeSource)?.label ?? activeSource ?? '',
  );
  const savedPasswordCount = $derived(rows.filter((r, i) => r.supported && keep[i] && (r.saved_password || r.saved_sr_password)).length);
  const hasFolders = $derived(rows.some((r) => r.supported && r.folder));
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

  let sourcesReqId = 0;
  async function loadSources(): Promise<void> {
    const reqId = ++sourcesReqId;
    loadingSources = true;
    sourcesError = '';
    try {
      const next = await importSources(wsId);
      if (reqId !== sourcesReqId) return;
      sources = next;
    } catch (e) {
      if (reqId !== sourcesReqId) return;
      sourcesError = loadErrorText(e);
      sources = [];
    } finally {
      if (reqId === sourcesReqId) loadingSources = false;
    }
  }

  async function pick(s: SourceStatus, forceRescan = false): Promise<void> {
    if (!s.present || scanning) return;
    const cached = !forceRescan ? scanCache.get(s.source) : undefined;
    activeSourceStatus = s;
    fileName = null;
    retryLoad = () => importScan(wsId, s.source);
    await runScan(s.source, s.path ?? null, async () => {
      const res = cached ?? (await importScan(wsId, s.source));
      scanCache.set(s.source, res);
      return res;
    });
  }

  async function pickFile(e: Event): Promise<void> {
    const input = e.currentTarget as HTMLInputElement;
    const f = input.files?.[0];
    input.value = '';
    if (!f || scanning) return;
    if (f.size > MAX_FILE_BYTES) {
      toasts.error('File too large', `${f.name} is larger than 8 MiB.`);
      return;
    }
    const content = await f.text();
    activeSourceStatus = null;
    fileName = f.name;
    retryLoad = () => importScan(wsId, { content });
    await runScan(null, null, retryLoad);
  }

  async function runScan(
    source: ImportSource | null,
    path: string | null,
    load: () => Promise<ImportScanResult>,
  ): Promise<void> {
    const seq = ++scanSeq;
    activeSource = source;
    step = 'preview';
    scanning = true;
    scanError = '';
    rows = [];
    keep = [];
    warnings = [];
    rowOutcomes = {};
    importBanner = '';
    pickerRowIndex = null;
    scanPath = path;
    try {
      const [res, savedConns] = await Promise.all([
        load(),
        connectionList.refresh().then(() => connectionList.rows),
        brokers.load(wsId, { withSections: false }).catch(() => {}),
      ]);
      if (seq !== scanSeq) return;
      activeSource = res.source;
      const saved: ImportTargetProfile[] = [
        ...savedConns,
        ...brokers.clusters.map(brokerClusterToTarget),
      ];
      existing = saved;
      const idx = buildSavedConnectionIndex(saved);
      targets = res.connections.map((c) => matchUniqueTarget(idx, c));
      actions = res.connections.map((c, i) => (targets[i] || !c.supported ? 'skip' : 'create'));
      envs = res.connections.map(defaultImportEnvironment);
      rows = res.connections;
      scanPath = res.path ?? path;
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
    fileName = null;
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

  function mergeSavedConnections(savedOnes: readonly ImportTargetProfile[]): void {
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
    }
    if (submittedIndices.length === 0) {
      toasts.info('Nothing selected', 'Pick at least one connection to import.');
      return;
    }
    creating = true;
    try {
      const folders = await folderSections(
        keepFolders ? submittedIndices.map((i) => rows[i].folder ?? '') : [],
        [...connectionList.sections, ...createdSections],
        targetSectionId || null,
        async (name, parent_id) => {
          const sec = await api.post<ConnectionSection>(`/workspaces/${encodeURIComponent(wsId)}/connection-sections`, { name, parent_id });
          createdSections.push(sec);
          return sec;
        },
      );
      for (const i of submittedIndices) {
        const c = rows[i] as ParsedConnection & { kind: ImportConnectionKind };
        picked.push(buildImportItem(c, actions[i] === 'update' ? 'update' : 'create', {
          target: connIndex.byId.get(targets[i]),
          environment: envs[i] ?? 'dev',
          savePassword: savePasswords,
          sectionId: c.folder ? folders.get(c.folder) : undefined,
        }));
      }
      const res = await importCreate(wsId, { connections: picked, section_id: targetSectionId || null });
      const batchOutcomes = reconcileImportResults(rows, submittedIndices, actions, res, targets);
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
      const createdClusters = res.created_clusters ?? [];
      const updatedClusters = res.updated_clusters ?? [];
      mergeSavedConnections([
        ...res.created,
        ...res.updated,
        ...createdClusters.map(brokerClusterToTarget),
        ...updatedClusters.map(brokerClusterToTarget),
      ]);

      const createdTotal = res.created.length + createdClusters.length;
      const updatedTotal = res.updated.length + updatedClusters.length;
      const made = createdTotal + updatedTotal;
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
          `${createdTotal} created, ${updatedTotal} updated, ${res.skipped.length} skipped. Existing passwords are retained on updates.`,
        );
      } else {
        toasts.info('Nothing imported');
      }
      const needPw: PasswordPromptRow[] = [];
      for (const [i, o] of batchOutcomes.entries()) {
        if (o.status !== 'created' || !stillNeedsPassword(rows[i], savePasswords)) continue;
        if (o.conn) needPw.push({ type: 'connection', conn: o.conn });
        else if (o.cluster) needPw.push({ type: 'kafka', cluster: o.cluster });
      }
      if (needPw.length > 0) {
        pwRows = needPw;
        step = 'passwords';
        return;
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
        Otto reads each tool’s config from its standard location on this machine, or a
        file you choose. For Navicat, use File → Export Connections and tick Export
        Password to bring the passwords across.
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
              title={s.present ? undefined : `${s.label} has no saved connections in its usual place. Use an exported file instead.`}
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
      {/if}
      <button class="tool present file-tool" onclick={() => fileInput?.click()}>
        <span class="tool-icon"><Icon name="file" size={16} /></span>
        <span class="tool-body">
          <span class="tool-name">From a file…</span>
          <span class="tool-sub found">Navicat .ncx, Otto export, RedisInsight, or a tool’s config file</span>
        </span>
        <span class="tool-caret"><Icon name="chevronRight" size={13} /></span>
      </button>
      <input bind:this={fileInput} type="file" accept=".ncx,.json,.csv,.xml" hidden onchange={(e) => void pickFile(e)} />
    </div>
  {:else if step === 'passwords'}
    <ImportPasswordsStep rows={pwRows} />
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
          onretry={() => retryLoad && void runScan(activeSourceStatus?.source ?? null, activeSourceStatus?.path ?? null, retryLoad)}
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
                <select class="input" aria-label="Target section for imported connections" bind:value={targetSectionId} disabled={creating}>
                  <option value="">Ungrouped</option>
                  {#each orderedSectionList as sec (sec.id)}
                    <option value={sec.id}>{sectionPath(connectionList.sections, sec.id)}</option>
                  {/each}
                </select>
              </label>
            {/if}
          </div>

          {#if savedPasswordCount > 0 || hasFolders}
            <div class="prev-options">
              {#if savedPasswordCount > 0}
                <label><input type="checkbox" bind:checked={savePasswords} disabled={creating} /> Save {plural(savedPasswordCount, 'password')} from this file in the Keychain</label>
              {/if}
              {#if hasFolders}
                <label><input type="checkbox" bind:checked={keepFolders} disabled={creating} /> Recreate the tool’s folders as sections</label>
              {/if}
            </div>
          {/if}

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
                    <span class="row-name ellipsis" title={c.name}>{c.name}</span>
                    {#if summarizeParsedConnection(c) || (keepFolders && c.folder)}
                      <span class="row-desc mono ellipsis" title={summarizeParsedConnection(c)}>{keepFolders && c.folder ? `${c.folder} · ` : ''}{summarizeParsedConnection(c)}</span>
                    {/if}
                  </span>
                  {#if c.supported}
                    <select class="input" aria-label={`Action for ${c.name}`} bind:value={actions[i]} disabled={!keep[i] || creating}>
                      <option value="create">Create new</option>
                      <option value="skip">Skip</option>
                      <option value="update" disabled={!hasUpdateTargets}>{hasUpdateTargets ? 'Update existing' : 'Update existing (none of this kind)'}</option>
                    </select>
                    {#if actions[i] === 'create'}
                      <select class="input env-select" class:prod={envs[i] === 'prod'} aria-label={`Environment for ${c.name}`} bind:value={envs[i]} disabled={!keep[i] || creating}>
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
                    {#if (c.saved_password || c.saved_sr_password) && savePasswords && !c.needs_password}
                      <Badge tone="ok" label="Password → Keychain" title="The password from this file is saved in the Keychain, never in Otto’s database" />
                    {:else if stillNeedsPassword(c, savePasswords)}
                      <Badge tone="warn" label="Needs password" title="No password is imported — set it before connecting" />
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
                {#if c.supported && c.note}
                  <div class="row-sub row-note"><Icon name="warning" size={12} /> {c.note}</div>
                {/if}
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
            <Icon name="key" size={12} />
            {#if savedPasswordCount > 0 && savePasswords}
              Passwords from this file go to the Keychain. Anyone with the file can read them, so delete it after importing.
            {:else}
              Rows marked Needs password arrive without one; Otto asks for them after the import.
            {/if}
          </p>
        {/if}
      {/if}
    </div>
  {/if}

  {#snippet footer()}
    {#if step === 'pick'}
      <button class="btn" onclick={close}>Cancel</button>
    {:else if step === 'passwords'}
      <button class="btn primary" onclick={onclose}>Done</button>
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
  .row-main { flex: 1 1 0; display: flex; flex-direction: column; gap: 1px; min-width: 0; }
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
  .file-tool { width: 100%; }
  .prev-options { display: flex; flex-direction: column; gap: var(--sp-1); font-size: var(--fs-s); }
  .prev-options label { display: inline-flex; align-items: center; gap: var(--sp-2); }
  .row-note { display: flex; align-items: center; gap: var(--sp-1); color: var(--warning); }
  .imp-note { margin: 0; display: flex; align-items: center; gap: 6px; font-size: var(--fs-xs); color: var(--text-dim); }
  .grow { flex: 1; }
  @media (max-width: 640px) {
    .tool-grid { grid-template-columns: 1fr; }
    .row-top { flex-wrap: wrap; }
    .row-main { flex: 1 1 calc(100% - 60px); }
    .row-sub, .row-err { padding-inline-start: 0; }
  }
</style>
