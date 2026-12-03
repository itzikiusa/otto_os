<script lang="ts">
  import { announce } from '../../lib/announce.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import Badge from '../../lib/components/Badge.svelte';
  import { plural } from '../../lib/plural';
  // Import connections from another DB tool. No file picker, no path config: the
  // daemon reads each tool's config from its own standard location. Three steps —
  //   1. pick a tool (the daemon already told us which are present + how many),
  //   2. scan it and preview the parsed connections (supported rows checked,
  //      unsupported rows greyed with the reason),
  //   3. create the kept ones (passwords are never imported — the user sets them
  //      after, exactly like a hand-made connection).
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { toastError } from '../../lib/toastError';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { sectionPath, orderedSections } from './connectionRows';
  import { importSources, importScan, importCreate } from '../../lib/api/client';
  import type {
    Connection,
    ConnectionKind,
    ImportSource,
    SourceStatus,
    ParsedConnection,
    ImportCreateItem,
  } from '../../lib/api/types';

  interface Props {
    /** Workspace the import endpoints are scoped to (same one the page uses). */
    wsId: string;
    onclose: () => void;
    /** Called after a successful create so the page can refresh its list. */
    onimported: () => void;
  }
  let { wsId, onclose, onimported }: Props = $props();

  // Same kind→icon mapping the connection list rows use, so a row reads the same.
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
  // A failed load must not read as "no tools found" — shown inline with Retry.
  let sourcesError = $state('');

  // Step 2 — scan of one tool.
  let activeSource = $state<ImportSource | null>(null);
  let activeSourceStatus = $state<SourceStatus | null>(null);
  let scanning = $state(false);
  let scanError = $state('');
  let scanSeq = 0;
  let scanPath = $state<string | null>(null);
  let warnings = $state<string[]>([]);
  let rows = $state<ParsedConnection[]>([]);
  // Per-row keep flag (index-aligned with `rows`). Unsupported rows are never set.
  let keep = $state<boolean[]>([]);
  let existing = $state<Connection[]>([]);
  let actions = $state<('create' | 'update' | 'skip')[]>([]);
  let targets = $state<string[]>([]);
  let filterQuery = $state('');
  let targetSectionId = $state('');

  // Step 3 — create in flight.
  let creating = $state(false);

  const orderedSectionList = $derived(orderedSections(connectionList.sections));
  const filteredRows = $derived.by(() => {
    const q = filterQuery.trim().toLowerCase();
    const out: { row: ParsedConnection; index: number }[] = [];
    for (let i = 0; i < rows.length; i++) {
      const r = rows[i];
      if (!q || r.name.toLowerCase().includes(q) || (r.kind ?? '').toLowerCase().includes(q) || summarize(r).toLowerCase().includes(q)) {
        out.push({ row: r, index: i });
      }
    }
    return out;
  });

  const activeLabel = $derived(
    sources.find((s) => s.source === activeSource)?.label ?? activeSource ?? '',
  );
  const selectableCount = $derived(rows.filter((r) => r.supported).length);
  const selectedCount = $derived(keep.filter(Boolean).length);
  const allSelected = $derived(selectableCount > 0 && selectedCount === selectableCount);
  // Selected rows that will actually do something (a kept row set to "Skip"
  // imports nothing, so it isn't counted on the Import button).
  const actionableCount = $derived(
    rows.filter((r, i) => r.supported && keep[i] && (actions[i] ?? 'create') !== 'skip').length,
  );
  // An "Update existing" row with no target picked can't be sent.
  const missingTarget = $derived(
    rows.some((r, i) => r.supported && keep[i] && actions[i] === 'update' && !targets[i]),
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

  async function pick(s: SourceStatus): Promise<void> {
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
    scanPath = s.path ?? null;
    try {
      // A fresh read of the shared list (it may have changed since it loaded).
      const [res, saved] = await Promise.all([importScan(wsId, s.source), connectionList.refresh().then(() => connectionList.rows)]);
      if (seq !== scanSeq) return;
      existing = saved;
      targets = res.connections.map(c => { const matches = saved.filter(e => e.name === c.name && e.kind === c.kind); return matches.length === 1 ? matches[0].id : ''; });
      actions = res.connections.map((c, i) => targets[i] || !c.supported ? 'skip' : 'create');
      rows = res.connections;
      scanPath = res.path ?? s.path ?? null;
      warnings = res.warnings;
      // Supported rows are kept by default; unsupported can never be selected.
      keep = res.connections.map((c) => c.supported);
    } catch (e) {
      if (seq !== scanSeq) return;
      // Keep the tool + scan step mounted with an inline Retry instead of
      // dropping back to the picker and losing context.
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
    scanPath = null;
    filterQuery = '';
  }

  function toggleRow(i: number): void {
    if (!rows[i]?.supported) return;
    keep[i] = !keep[i];
  }

  function selectAll(on: boolean): void {
    const visibleIdx = new Set(filteredRows.map((x) => x.index));
    keep = rows.map((c, i) => (c.supported && visibleIdx.has(i) ? on : (keep[i] ?? false)));
  }

  // Best-effort one-line summary of a parsed connection's params (host / db),
  // falling back to the name when nothing obvious is there.
  function summarize(c: ParsedConnection): string {
    const p = (c.params ?? {}) as Record<string, unknown>;
    if (c.kind === 'mongodb') return String(p.conn_string ?? '');
    if (c.kind === 'custom') return String(p.command_template ?? '');
    const host = p.host !== undefined && p.host !== '' ? String(p.host) : '';
    if (!host) return '';
    const port = p.port !== undefined && p.port !== '' ? `:${p.port}` : '';
    const db = p.db !== undefined && p.db !== '' ? ` / ${p.db}` : '';
    const user = p.user !== undefined && p.user !== '' ? `${p.user}@` : '';
    return `${user}${host}${port}${db}`;
  }

  async function create(): Promise<void> {
    if (creating) return;
    const picked: ImportCreateItem[] = rows.flatMap((c, i) => c.supported && keep[i] && c.kind ? [{
      name: c.name, kind: c.kind, params: c.params, action: actions[i] ?? 'create',
      ...(actions[i] === 'update' ? { target_id: targets[i] } : {}),
    }] : []);
    if (picked.length === 0) {
      toasts.info('Nothing selected', 'Pick at least one connection to import.');
      return;
    }
    creating = true;
    try {
      const res = await importCreate(wsId, { connections: picked, section_id: targetSectionId || null });
      const made = res.created.length + res.updated.length;
      const failed = res.failed.length;
      if (made > 0) {
        toasts.success(
          `Imported ${made}`,
          failed > 0
            ? `${failed} failed — set passwords on imported connections before connecting.`
            : `${res.created.length} created, ${res.updated.length} updated, ${res.skipped.length} skipped. Existing passwords are retained on updates.`,
        );
      }
      if (failed > 0) {
        // Surface the individual failures so they aren't silently lost.
        const detail = res.failed.map((f) => `${f.name}: ${f.error}`).join('\n');
        toasts.error(`Couldn’t import ${plural(failed, 'connection')}`, detail);
      }
      if (made === 0 && failed === 0) {
        toasts.info('Nothing imported');
      }
      onimported();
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
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  $effect(() => { if (loadingSources) announce('Looking for installed tools…'); });
  $effect(() => { if (sourcesError) announce(`Couldn’t look for installed tools. ${sourcesError}`, { assertive: true }); });
  $effect(() => { if (scanning) announce(`Scanning ${activeLabel}…`); });
  $effect(() => { if (scanError) announce(`Couldn’t scan ${activeLabel}. ${scanError}`, { assertive: true }); });
</script>

<Modal title="Import connections" width={560} onclose={close}>
  {#if step === 'pick'}
    <div class="imp">
      <p class="imp-hint">
        Otto reads each tool’s config from its standard location on this machine — no
        file to pick. Choose a tool to see the connections it has. Passwords are never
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
                ? `${s.label} — ${s.count ?? 0} connections found`
                : `${s.label} — not found`}
            >
              <span class="tool-icon"><Icon name="plug" size={16} /></span>
              <span class="tool-body">
                <span class="tool-name">{s.label}</span>
                <span class="tool-sub" class:found={s.present}>
                  {#if s.present}
                    {plural(s.count ?? 0, 'connection')} found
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
          onretry={() => activeSourceStatus && void pick(activeSourceStatus)}
        />
      {:else}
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
              {selectedCount} of {selectableCount} selected{#if filterQuery.trim()} · {filteredRows.length} shown{/if}
            </span>
            <span class="grow"></span>
            <button
              class="link-btn"
              disabled={selectableCount === 0 || allSelected}
              onclick={() => selectAll(true)}
            >
              Select all
            </button>
            <span class="dot-sep">·</span>
            <button
              class="link-btn"
              disabled={selectedCount === 0}
              onclick={() => selectAll(false)}
            >
              None
            </button>
          </div>

          <div class="rows" role="list">
            {#if filteredRows.length === 0}
              <p class="imp-empty rows-empty">No scanned connections match “{filterQuery.trim()}”.</p>
            {:else}
            {#each filteredRows as { row: c, index: i } (c.name + i)}
              <div class="import-row" class:disabled={!c.supported} role="listitem">
                <input
                  type="checkbox"
                  class="row-check"
                  checked={Boolean(keep[i])}
                  disabled={!c.supported}
                  onchange={() => toggleRow(i)}
                  aria-label={`Import ${c.name}`}
                />
                <span class="row-kind" title={c.kind ?? 'unsupported'}>
                  <Icon name={c.kind ? kindIcons[c.kind] : 'plug'} size={13} />
                </span>
                <span class="row-main">
                  <span class="row-name ellipsis">{c.name}</span>
                  {#if summarize(c)}
                    <span class="row-desc mono ellipsis">{summarize(c)}</span>
                  {/if}
                </span>
                <span class="grow"></span>
                {#if c.supported}
                  <select aria-label={`Action for ${c.name}`} bind:value={actions[i]} disabled={!keep[i]}>
                    <option value="create">Create new</option><option value="skip">Skip</option>
                    <option value="update" disabled={!existing.some(e => e.kind === c.kind)}>Update existing</option>
                  </select>
                  {#if actions[i] === 'update'}
                    <select aria-label={`Update target for ${c.name}`} bind:value={targets[i]} required>
                      <option value="" disabled>Choose connection</option>
                      {#each existing.filter(e => e.kind === c.kind) as target (target.id)}<option value={target.id}>{target.name}</option>{/each}
                    </select>
                  {/if}
                  {#if c.kind}<Badge variant="outline" label={c.kind} />{/if}
                  {#if c.needs_password}
                    <Badge tone="warn" label="Needs password" title="No password was imported — set it before connecting" />
                  {/if}
                {:else}
                  <Badge label={c.note ?? 'Not supported'} title={c.note ?? 'Not supported'} />
                {/if}
              </div>
            {/each}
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
      <button class="btn" onclick={close} disabled={creating}>Cancel</button>
      <button
        class="btn primary"
        onclick={() => void create()}
        disabled={creating || scanning || !!scanError || actionableCount === 0 || missingTarget}
        title={missingTarget
          ? 'Choose which connection to update for every "Update existing" row'
          : actionableCount === 0 && !scanning
            ? 'Select at least one connection to create or update'
            : undefined}
      >
        {creating ? 'Importing…' : `Import ${actionableCount} selected`}
      </button>
    {/if}
  {/snippet}
</Modal>

<style>
  .imp {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .imp-hint {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.5;
  }
  .imp-empty {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    font-style: italic;
    line-height: 1.5;
  }

  /* Step 1 — tool tiles. */
  .tool-grid {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 8px;
  }
  .tool {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    color: var(--text);
    cursor: pointer;
    text-align: start;
    transition:
      border-color var(--dur-fast) ease-out,
      background var(--dur-fast) ease-out;
  }
  .tool:disabled {
    opacity: var(--disabled-opacity);
    cursor: not-allowed;
  }
  .tool.present:hover {
    border-color: var(--accent);
    background: color-mix(in srgb, var(--accent) 8%, var(--surface-2));
  }
  .tool-icon {
    width: 30px;
    height: 30px;
    flex-shrink: 0;
    border-radius: var(--radius-s);
    display: grid;
    place-items: center;
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .tool-body {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    flex: 1;
  }
  .tool-name {
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .tool-sub {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .tool-sub.found {
    color: var(--accent-text);
  }
  .tool-caret {
    color: var(--text-dim);
    flex-shrink: 0;
  }

  /* Loading bar (shared by sources + scan). */
  .imp-loading {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 8px 0;
  }
  .imp-loading-text {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }

  /* Step 2 — preview header. */
  .prev-head {
    display: flex;
    align-items: center;
    gap: 10px;
    min-width: 0;
  }
  .prev-title {
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .prev-path {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    min-width: 0;
    flex: 0 1 auto;
  }
  .prev-warn {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 8px 10px;
    border-radius: var(--radius-s);
    background: color-mix(in srgb, var(--warning) 10%, transparent);
  }
  .prev-warn-line {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--warning);
    line-height: 1.4;
  }
  .prev-filters {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
  }
  .prev-filter-input {
    flex: 1 1 180px;
    min-width: 0;
  }
  .prev-section {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .prev-section select {
    max-width: 190px;
  }
  .rows-empty {
    padding: var(--sp-4);
  }
  .prev-toolbar {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .prev-count {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .dot-sep {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .link-btn {
    border: none;
    background: transparent;
    color: var(--accent-text);
    font-size: var(--fs-s);
    cursor: pointer;
    padding: 2px 4px;
    border-radius: var(--radius-s);
  }
  .link-btn:hover:not(:disabled) {
    text-decoration: underline;
  }
  .link-btn:disabled {
    color: var(--text-dim);
    opacity: var(--disabled-opacity);
    cursor: default;
  }

  /* Step 2 — rows. */
  .rows {
    display: flex;
    flex-direction: column;
    gap: 1px;
    max-height: 46vh;
    overflow-y: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
  }
  .import-row {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 10px;
  }
  .import-row:hover:not(.disabled) {
    background: var(--hover);
  }
  .import-row.disabled {
    cursor: not-allowed;
    opacity: var(--disabled-opacity);
  }
  .row-check {
    flex-shrink: 0;
    accent-color: var(--accent);
    width: 15px;
    height: 15px;
  }
  .row-kind {
    width: 22px;
    height: 22px;
    flex-shrink: 0;
    border-radius: var(--radius-s);
    display: grid;
    place-items: center;
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .import-row.disabled .row-kind {
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .row-main {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
  }
  .row-name {
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .row-desc {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ellipsis {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .imp-note {
    margin: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .grow {
    flex: 1;
  }

  @media (max-width: 640px) {
    .tool-grid {
      grid-template-columns: 1fr;
    }
  }
</style>
