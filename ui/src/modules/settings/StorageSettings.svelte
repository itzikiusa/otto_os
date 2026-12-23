<script module lang="ts">
  import { getDateTimeFormat, getNumberFormat } from '../../lib/intlCache';
  const STOR_INT_FMT = getNumberFormat();
  const STOR_TIME_FMT = getDateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
  const fmtStorTime = (iso: string): string => { const d = new Date(iso); return Number.isNaN(d.getTime()) ? iso : STOR_TIME_FMT.format(d); };
</script>

<script lang="ts">
  // Settings ▸ Storage (root): what Otto keeps on this Mac, per category, and
  // the clean-ups that are safe to offer. Sizes are measured by the daemon only
  // when this page asks (GET /admin/storage, cached there and here); "older than
  // N days" shows a preview from the same selection the delete runs, asks once
  // through confirmer.ask(), then deletes (POST /admin/storage/{id}/clean).
  // Automatic clean-up per category is off unless switched on here.
  import { onMount } from 'svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { api } from '../../lib/api/client';
  import type { StorageCached, StorageCategory, StorageCleanReport, StorageReport } from '../../lib/api/types';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { formatBytes } from '../../lib/metric-format';
  import { loadErrorText } from '../../lib/loadError';
  import { toastError } from '../../lib/toastError';
  import { plural, pluralNoun } from '../../lib/plural';
  import { sectionLabel } from './sections';
  import SectionIntro from './SectionIntro.svelte';
  import SettingsGroup from './SettingsGroup.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { usePagePoll } from '../../lib/pagePoll.svelte';
  import {
    CLEAN_DAYS, GROUPS, RETENTION_DAYS, cleanSummary, daysFor, groupCategories, groupSummary, incompleteCategory,
    loadStorageView, saveStorageView, storageCache, unlistedBytes,
  } from './storageView';

  let report = $state<StorageReport | null>(storageCache.report);
  let loading = $state(false);
  let loadError = $state('');
  const view = $state(loadStorageView());
  /** The preview of the open category (cleared when it or its window changes). */
  let preview = $state<StorageCleanReport | null>(null);
  let previewFor = $state<{ id: string; days: number } | null>(null);
  let previewSeq = 0;
  let busy = $state(false);
  let root = $state<HTMLElement | null>(null);

  $effect(() => saveStorageView({ open: view.open, days: { ...view.days }, scroll: view.scroll }));

  let loadSeq = 0;
  async function load(refresh = false): Promise<void> {
    if (loading) return;
    const seq = typeof loadSeq === 'number' ? ++loadSeq : 0;
    loading = true;
    if (typeof previewSeq === 'number') previewSeq++;
    preview = null;
    if (typeof previewFor !== 'undefined') previewFor = null;
    loadError = '';
    try {
      const next = await api.get<StorageReport>(refresh ? '/admin/storage?refresh=true' : '/admin/storage');
      if (typeof loadSeq === 'number' && seq !== loadSeq) return;
      report = next;
      storageCache.report = next;
    } catch (e) {
      if (typeof loadSeq === 'number' && seq !== loadSeq) return;
      // The stale notice is local to this view. A new mount must retry.
      if (storageCache.report === report) storageCache.report = null;
      loadError = loadErrorText(e);
    } finally {
      if (typeof loadSeq !== 'number' || seq === loadSeq) loading = false;
    }
  }

  /** A clean-up or a setting changed elsewhere, or while an action ran here. */
  let missed = $state(false);
  /** The daemon had no figures to give (it restarted, or it is measuring). */
  let owed = false;
  /** Follow the settings and the daemon's last figures. It never measures:
   *  figures from before a clean-up are marked, and Refresh measures again. */
  async function follow(): Promise<boolean> {
    if (busy || loading) { missed = true; return true; }
    const seq = loadSeq;
    let cached: StorageCached;
    try { cached = await api.get<StorageCached>('/admin/storage?cached=true'); }
    catch { return false; }
    if (!report || seq !== loadSeq) return true;
    if (busy || loading) { missed = true; return true; }
    const next = cached.report;
    owed = !next;
    if (!next) {
      for (const c of report.categories) c.retention_days = cached.retention[c.id] ?? 0;
      return true;
    }
    // Fill the rows in place: an open question or preview keeps its row.
    const rows = report.categories;
    const same = rows.length === next.categories.length && next.categories.every((c, i) => c.id === rows[i].id);
    if (same) next.categories.forEach((c, i) => Object.assign(rows[i], c));
    report = same ? { ...next, categories: rows } : next;
    storageCache.report = report;
    return true;
  }
  $effect(() => {
    if (!missed || busy || loading) return;
    missed = false;
    void follow();
  });
  useResourceSync({ kinds: ['storage'], refetch: follow });
  usePagePoll(() => (owed ? follow() : true), 30_000);

  onMount(() => {
    // The page body scrolls; keep its position across visits (restored once
    // the rows are there to scroll).
    const body = root?.querySelector<HTMLElement>('.page-body');
    let raf = 0;
    const restore = () => {
      if (raf) cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => {
        raf = 0;
        if (body) body.scrollTop = view.scroll;
      });
    };
    if (report) restore();
    else void load().then(restore);
    if (!body) {
      return () => {
        previewSeq++;
        if (raf) cancelAnimationFrame(raf);
      };
    }
    let t: ReturnType<typeof setTimeout> | undefined;
    const onScroll = () => {
      clearTimeout(t);
      t = setTimeout(() => (view.scroll = Math.round(body.scrollTop)), 150);
    };
    body.addEventListener('scroll', onScroll, { passive: true });
    return () => {
      previewSeq++;
      if (raf) cancelAnimationFrame(raf);
      clearTimeout(t);
      body.removeEventListener('scroll', onScroll);
    };
  });

  const total = $derived(report?.data_dir_bytes ?? 0);
  const share = (bytes: number): string =>
    `${total > 0 ? Math.min(100, Math.max(0.5, (bytes / total) * 100)) : 0}%`;
  const measuredAt = $derived(
    report ? fmtStorTime(report.computed_at) : '',
  );

  function toggle(id: string): void {
    if (typeof previewSeq === 'number') previewSeq++;
    view.open = view.open === id ? null : id;
    preview = null;
    if (typeof previewFor !== 'undefined') previewFor = null;
  }

  function setDays(c: StorageCategory, ev: Event): void {
    if (typeof previewSeq === 'number') previewSeq++;
    view.days[c.id] = Number((ev.currentTarget as HTMLSelectElement).value);
    preview = null;
    if (typeof previewFor !== 'undefined') previewFor = null;
  }

  async function runPreview(c: StorageCategory): Promise<void> {
    const seq = typeof previewSeq === 'number' ? ++previewSeq : 0;
    const days = daysFor(view, c.id);
    busy = true;
    try {
      const next = await api.post<StorageCleanReport>(`/admin/storage/${encodeURIComponent(c.id)}/clean`, {
        older_than_days: days,
        dry_run: true,
      });
      if (typeof previewSeq === 'number' && seq !== previewSeq) return;
      if (view.open !== c.id || daysFor(view, c.id) !== days) return;
      preview = next;
      if (typeof previewFor !== 'undefined') previewFor = { id: c.id, days };
    } catch (e) {
      if (typeof previewSeq === 'number' && seq !== previewSeq) return;
      toastError('Couldn’t preview the clean-up', e);
    } finally {
      if (typeof previewSeq !== 'number' || seq === previewSeq) busy = false;
    }
  }

  async function apply(c: StorageCategory): Promise<void> {
    if (!preview) return;
    if (typeof previewFor !== 'undefined' && previewFor && previewFor.id !== c.id) return;
    const days = preview.older_than_days;
    const ok = await confirmer.ask(
      `Delete data older than ${days} days from ${c.label}? The preview found ${cleanSummary(preview.items)} ` +
        `(about ${formatBytes(preview.total_bytes)}). Otto checks the age again at deletion, so totals can change. ` +
        'Deleted data can’t be recovered.',
      { title: `Clean up ${c.label}`, confirmLabel: 'Delete', danger: true },
    );
    if (!ok) return;
    if (typeof previewFor !== 'undefined' && previewFor && previewFor.id !== c.id) return;
    busy = true;
    try {
      const r = await api.post<StorageCleanReport>(`/admin/storage/${encodeURIComponent(c.id)}/clean`, { older_than_days: days, confirm: true });
      preview = null;
      if (typeof previewFor !== 'undefined') previewFor = null;
      const after =
        r.compaction === 'next_restart'
          ? ' The database file shrinks at the next restart.'
          : r.compaction === 'reclaimed'
            ? ' The database space was given back.'
            : '';
      toasts.success(`Cleaned up ${c.label}`, `Otto selected ${cleanSummary(r.items)} for deletion, about ${formatBytes(r.total_bytes)}.${after}`);
      await load(true);
    } catch (e) {
      toastError(`Couldn’t clean up ${c.label}`, e);
    } finally {
      busy = false;
    }
  }

  async function setRetention(c: StorageCategory, ev: Event): Promise<void> {
    const select = ev.currentTarget as HTMLSelectElement;
    if (busy || loading) {
      select.value = String(c.retention_days);
      return;
    }
    const days = Number(select.value);
    if (days > 0) {
      const ok = await confirmer.ask(
        `Every hour, Otto will delete ${c.label.toLowerCase()} older than ${days} days, the same way “Clean up” does. ` +
          'Deleted data can’t be recovered. You can switch it off here at any time.',
        { title: `Automatic clean-up of ${c.label}`, confirmLabel: `Keep ${days} days`, danger: true },
      );
      if (!ok || busy || loading || !report?.categories.includes(c)) {
        select.value = String(c.retention_days);
        return;
      }
    }
    busy = true;
    try {
      await api.put(`/admin/storage/${encodeURIComponent(c.id)}/retention`, { days });
      c.retention_days = days;
      toasts.success(days > 0 ? `${c.label}: kept for ${days} days` : `${c.label}: automatic clean-up off`);
    } catch (e) {
      select.value = String(c.retention_days);
      toastError('Couldn’t change the automatic clean-up', e);
    } finally {
      busy = false;
    }
  }

  const PREVIEW_ROWS = 30;
  const kindLabel = { rows: 'row', partition: 'row', folder: 'file', file: 'file' } as const;
</script>

<div class="settings-section" bind:this={root}>
  <PageHeader title={sectionLabel('storage')} subtitle="What Otto keeps on this Mac">
    {#snippet actions()}
      {#if !loadError}
      <button class="btn" onclick={() => load(true)} disabled={loading || busy} data-keep title="Measure again">
        <Icon name="refresh" size={13} />
        {loading ? 'Measuring…' : 'Refresh'}
      </button>
      {/if}
    {/snippet}
  </PageHeader>
  <PageBody width="readable" onrefresh={busy || loading ? undefined : () => load(true)}>
    <SectionIntro>
      Measuring storage leaves your files intact. Nothing is deleted unless you clean up a category here or switch on
      its automatic clean-up. Repositories, workspaces, vault notes, connections, secrets and live sessions are never
      touched.
    </SectionIntro>
    {#if !report}
      <LoadState what="storage sizes" {loading} error={loadError} empty={true} onretry={() => load()} variant="page" />
    {:else}
      <p class="summary" data-testid="storage-summary">
        {#if loadError}<strong>Stale measurement</strong> · {/if}
        {formatBytes(report.data_dir_bytes)} in Otto’s data folder · measured {measuredAt}{report.outdated ? ', before the last clean-up' : ''}
        {#if report.usage_store_note}<strong> · Partial breakdown. Usage tables are unavailable.</strong>{/if}
      </p>
      {#if loadError}
        <LoadState what="storage sizes" error={loadError} onretry={() => !busy && load(true)} variant="compact" />
      {/if}
      {#each GROUPS as g (g.id)}
        <SettingsGroup title={`${g.label} · ${groupSummary(report, g.id)}`} testid={`storage-group-${g.id}`}>
          {#if g.id === 'usage' && report.usage_store_note}
            <p class="note">{report.usage_store_note}</p>
          {/if}
          {#each groupCategories(report, g.id) as c (c.id)}
            {@const open = view.open === c.id}
            {@const incomplete = incompleteCategory(c, report.usage_store_note)}
            <div class="cat" class:open data-testid={`storage-cat-${c.id}`}>
              <button class="cat-row" aria-expanded={open} onclick={() => toggle(c.id)}>
                <Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
                <span class="cat-label">{c.label}</span>
                {#if c.retention_days > 0}<span class="auto" title="Automatic clean-up">{c.retention_days} d</span>{/if}
                {#if !incomplete}<span class="bar" aria-hidden="true"><span style:inline-size={share(c.bytes)}></span></span>
                <span class="size">{formatBytes(c.bytes)}</span>{:else}<span class="size">Unknown</span>{/if}
              </button>
              {#if open}
                <div class="detail">
                  <p class="hint">{c.id === 'usage-other' && report.usage_store_note
                    ? 'Includes the entire usage store folder while table sizes are unavailable.'
                    : c.hint}</p>
                  {#if c.parts.length}
                    {@const other = unlistedBytes(c)}
                    <ul class="parts" aria-label={`What ${c.label} holds`}>
                      {#each c.parts as p (p.label)}
                        <li><span class="mono">{p.label}</span><span class="size">{formatBytes(p.bytes)}</span></li>
                      {/each}
                      {#if other > 0}
                        <li><span>Other entries</span><span class="size">{formatBytes(other)}</span></li>
                      {/if}
                    </ul>
                  {/if}
                  {#if incomplete}
                    <p class="note">Skipped in cleanup until the usage store can be measured.</p>
                  {:else if c.cleanable}
                    <div class="controls">
                      <label for={`older-${c.id}`}>Clean up older than</label>
                      <select id={`older-${c.id}`} class="input" value={String(daysFor(view, c.id))} disabled={busy || loading} onchange={(e) => setDays(c, e)}>
                        {#each CLEAN_DAYS as d (d)}<option value={String(d)}>{d} days</option>{/each}
                      </select>
                      <button class="btn" disabled={busy || loading} onclick={() => runPreview(c)}>Preview</button>
                    </div>
                    {#if preview && preview.category === c.id}
                      <div class="preview" data-testid="storage-preview">
                        {#if report.usage_store_note}<p class="note">Only {c.label} is included. Usage tables could not be measured.</p>{/if}
                        {#if preview.items.length === 0}
                          <p class="dim">Nothing in {c.label} is older than {preview.older_than_days} days.</p>
                        {:else}
                          <p>
                            Otto would delete {cleanSummary(preview.items)}, about <strong>{formatBytes(preview.total_bytes)}</strong>.
                          </p>
                          <ul class="parts">
                            {#each preview.items.slice(0, PREVIEW_ROWS) as it, i (i)}
                              <li>
                                <span class="mono">{it.what}</span>
                                <span class="size">{STOR_INT_FMT.format(it.count)} {pluralNoun(it.count, kindLabel[it.kind])} · {formatBytes(it.bytes)}</span>
                              </li>
                            {/each}
                          </ul>
                          {#if preview.items.length > PREVIEW_ROWS}
                            <p class="dim">…and {plural(preview.items.length - PREVIEW_ROWS, 'more item')}.</p>
                          {/if}
                          <div class="controls">
                            <button class="btn danger" disabled={busy || loading} onclick={() => apply(c)}>Delete…</button>
                          </div>
                        {/if}
                      </div>
                    {/if}
                    <div class="controls">
                      <label for={`auto-${c.id}`}>Automatic clean-up</label>
                      <select id={`auto-${c.id}`} class="input" value={String(c.retention_days)} disabled={busy || loading} onchange={(e) => setRetention(c, e)}>
                        {#each RETENTION_DAYS as d (d)}<option value={String(d)}>{d === 0 ? 'Off' : `Keep ${d} days`}</option>{/each}
                      </select>
                    </div>
                  {:else}
                    <p class="dim">Shown for its size only.</p>
                  {/if}
                </div>
              {/if}
            </div>
          {/each}
        </SettingsGroup>
      {/each}
    {/if}
  </PageBody>
</div>

<style>
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .summary {
    margin: 0 0 var(--sp-6);
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .note,
  .hint,
  .dim {
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text-dim);
  }
  .cat-row {
    display: flex;
    align-items: center;
    gap: 8px;
    inline-size: 100%;
    min-block-size: 32px;
    padding: 0;
    border: 0;
    background: none;
    color: inherit;
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .cat-row:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
    border-radius: var(--radius-s);
  }
  .cat-label {
    flex: 1 1 auto;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 500;
  }
  .auto {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 0 4px;
  }
  .bar {
    flex: 0 1 120px;
    block-size: 4px;
    border-radius: 2px;
    background: var(--surface-3);
    overflow: hidden;
  }
  .bar > span {
    display: block;
    block-size: 100%;
    background: var(--border-strong);
  }
  .size {
    flex: none;
    min-inline-size: 5.5em;
    text-align: end;
    font-variant-numeric: tabular-nums;
    font-size: var(--fs-s);
  }
  .detail {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding-block: 10px 2px;
    padding-inline-start: 20px;
  }
  .parts {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: var(--fs-s);
  }
  .parts li {
    display: flex;
    justify-content: space-between;
    gap: 12px;
    min-inline-size: 0;
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    overflow-wrap: anywhere;
    min-inline-size: 0;
  }
  .parts .size {
    color: var(--text-dim);
  }
  .controls {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
  }
  .controls select {
    min-inline-size: 9rem;
    max-inline-size: 100%;
  }
  .preview {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    font-size: var(--fs-s);
  }
  .preview p {
    margin: 0;
  }
  /* Phone: a 44 px finger target for every row and control. */
  @media (pointer: coarse) {
    .cat-row,
    .controls select,
    .controls :global(.btn) {
      min-block-size: 44px;
    }
  }
  @media (max-width: 640px) {
    .bar {
      display: none;
    }
    .detail {
      padding-inline-start: 0;
    }
  }
</style>
