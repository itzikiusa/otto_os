<script lang="ts">
  import { untrack } from 'svelte';
  import { safeJsonParseResult } from '../../lib/safeJson';
  import { api } from '../../lib/api/client';
  import { copyWithToast } from '../../lib/clipboard';
  import { downloadBlob } from '../../lib/downloadBlob';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { TableWindow } from '../../lib/tableWindow.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import { keepRows } from '../../lib/quietRead';
  import type { BrokerCluster, SchemaSubject } from '../../lib/api/types';
  import type { SchemaSubjectsPage, SchemaVersionDetail } from './types';
  import SchemaVersionsPanel from './SchemaVersionsPanel.svelte';

  interface Props {
    cluster: BrokerCluster;
  }
  let { cluster }: Props = $props();
  const isPageActive = usePageActive();

  const PAGE_SIZE = 50;
  const BODY_CACHE_MAX = 32;

  // Paged subject summaries (bodies are fetched on demand when a subject is selected).
  let subjects = $state.raw<SchemaSubject[]>([]);
  let totalSubjects = $state(0);
  let page = $state(1);
  let subjectQuery = $state('');
  let loading = $state(true);
  let error = $state<string | null>(null);
  let selected = $state.raw<SchemaSubject | null>(null);
  let selectedBody = $state.raw<SchemaVersionDetail | null>(null);
  let bodyLoading = $state(false);
  let bodyError = $state<string | null>(null);
  // Toggle to show version history / compat panel for the selected subject.
  let showVersions = $state(false);
  // Phone: the subject list is the page until one is tapped (pushed, "‹ Subjects").
  let phoneOpen = $state(false);

  const bodyCache = new Map<string, SchemaVersionDetail>();
  let listCtl: AbortController | null = null;
  let bodyCtl: AbortController | null = null;
  let listReq = 0;
  let bodyReq = 0;

  function cacheBody(subject: string, detail: SchemaVersionDetail): void {
    bodyCache.delete(subject);
    if (bodyCache.size >= BODY_CACHE_MAX) {
      const oldest = bodyCache.keys().next().value;
      if (oldest !== undefined) bodyCache.delete(oldest);
    }
    bodyCache.set(subject, detail);
  }

  function loadBody(subject: string, force = false): void {
    bodyCtl?.abort();
    const req = ++bodyReq;
    const clusterId = cluster.id;
    if (!force) {
      const hit = bodyCache.get(subject);
      if (hit) {
        selectedBody = hit;
        bodyLoading = false;
        bodyError = null;
        return;
      }
    }
    const ctl = new AbortController();
    bodyCtl = ctl;
    selectedBody = null;
    bodyLoading = true;
    bodyError = null;
    api
      .get<SchemaVersionDetail>(
        `/brokers/clusters/${clusterId}/schema-registry/subjects/${encodeURIComponent(subject)}/versions/latest`,
        ctl.signal,
      )
      .then((detail) => {
        if (ctl.signal.aborted || req !== bodyReq || cluster.id !== clusterId) return;
        cacheBody(subject, detail);
        selectedBody = detail;
      })
      .catch((e) => {
        if (!ctl.signal.aborted && req === bodyReq && cluster.id === clusterId) {
          bodyError = loadErrorText(e);
        }
      })
      .finally(() => {
        if (req === bodyReq && cluster.id === clusterId) bodyLoading = false;
      });
  }

  function pick(s: SchemaSubject): void {
    selected = s;
    showVersions = false;
    phoneOpen = true;
    loadBody(s.subject);
  }

  const pageCount = $derived(Math.max(1, Math.ceil(totalSubjects / PAGE_SIZE)));
  const pageStart = $derived((Math.min(page, pageCount) - 1) * PAGE_SIZE);

  // Window the visible page of subjects.
  const tw = new TableWindow();
  const win = $derived(tw.range(subjects.length));
  let listEl = $state<HTMLDivElement>();
  $effect(() => {
    void win;
    tw.measure(listEl, '.srow');
  });
  // ⌘F over the loaded subject page.
  $effect(() =>
    tw.findRows(() => listEl, () => subjects, (s) => `${s.subject}\nv${s.version} · ${s.schema_type} · #${s.id}`, '.srow'),
  );

  function prettySchema(s: { schema: string }): string {
    const parsed = safeJsonParseResult(s.schema);
    return parsed.ok ? JSON.stringify(parsed.value, null, 2) : s.schema;
  }

  function downloadSchema(s: SchemaVersionDetail): void {
    const kind = s.schema_type.toUpperCase();
    const ext = kind === 'AVRO' ? 'avsc' : kind === 'PROTOBUF' ? 'proto' : 'json';
    const content = prettySchema(s);
    const blob = new Blob([content], { type: 'text/plain;charset=utf-8' });
    downloadBlob(blob, `${s.subject.replace(/[^a-zA-Z0-9._-]/g, '_')}-v${s.version}.${ext}`);
  }

  function load(targetPage = page, clearCache = false): void {
    listCtl?.abort();
    const ctl = new AbortController();
    listCtl = ctl;
    const req = ++listReq;
    const clusterId = cluster.id;
    const current = () => !ctl.signal.aborted && req === listReq && cluster.id === clusterId;
    if (clearCache) bodyCache.clear();
    loading = true;
    error = null;
    const offset = Math.max(0, (targetPage - 1) * PAGE_SIZE);
    const q = subjectQuery.trim();
    const qs = new URLSearchParams({
      summary: 'true',
      offset: String(offset),
      limit: String(PAGE_SIZE),
    });
    if (q) qs.set('q', q);
    api
      .get<SchemaSubjectsPage>(`/brokers/clusters/${clusterId}/schema-registry/subjects?${qs.toString()}`, ctl.signal)
      .then((res) => {
        if (!current()) return;
        subjects = res.items;
        totalSubjects = res.total;
        tw.reset(listEl);
        const keep = selected && res.items.find((x) => x.subject === selected!.subject);
        if (keep) {
          selected = keep;
          if (!selectedBody || selectedBody.subject !== keep.subject || clearCache) {
            loadBody(keep.subject, clearCache);
          }
        } else if (res.items.length > 0) {
          selected = res.items[0];
          showVersions = false;
          loadBody(res.items[0].subject, clearCache);
        } else {
          selected = null;
          selectedBody = null;
          bodyCtl?.abort();
        }
      })
      .catch((e) => {
        if (current()) error = loadErrorText(e);
      })
      .finally(() => {
        if (current()) loading = false;
      });
  }

  /** A version registered elsewhere: the page shown is read again, and the open
   *  subject's schema when its version moved. Filter, scroll and pick stay. */
  async function refreshQuietly(): Promise<boolean> {
    if (loading || bodyLoading || error) return true;
    const [req, clusterId, q] = [listReq, cluster.id, subjectQuery.trim()];
    const qs = new URLSearchParams({ summary: 'true', offset: String(Math.max(0, (page - 1) * PAGE_SIZE)), limit: String(PAGE_SIZE) });
    if (q) qs.set('q', q);
    const base = `/brokers/clusters/${clusterId}/schema-registry/subjects`;
    const current = () => req === listReq && cluster.id === clusterId;
    try {
      const res = await api.get<SchemaSubjectsPage>(`${base}?${qs.toString()}`);
      if (!current()) return true;
      subjects = keepRows(subjects, res.items, (s) => s.subject);
      totalSubjects = res.total;
      for (const s of res.items) if (bodyCache.get(s.subject)?.version !== s.version) bodyCache.delete(s.subject);
      const open = selected;
      const now = open && subjects.find((s) => s.subject === open.subject);
      if (!now) {
        // Deleted (the whole list is on this page): the first one, as on load.
        if (res.total <= PAGE_SIZE && !q && subjects[0]) {
          selected = subjects[0];
          showVersions = false;
          loadBody(subjects[0].subject);
        }
        return true;
      }
      selected = now;
      if (selectedBody && selectedBody.version !== now.version) {
        const breq = bodyReq;
        const body = await api.get<SchemaVersionDetail>(`${base}/${encodeURIComponent(now.subject)}/versions/latest`);
        if (!current() || breq !== bodyReq || selected?.subject !== body.subject) return true;
        cacheBody(body.subject, body);
        selectedBody = body;
      }
      return true;
    } catch {
      return false;
    }
  }
  $effect(() => {
    void cluster.id;
    const p = untrack(() => pagePollWhileVisible(refreshQuietly, { ms: 60_000, immediate: false }, isPageActive));
    return () => p.stop();
  });

  $effect(() => {
    void cluster.id;
    bodyCache.clear();
    subjectQuery = '';
    page = 1;
    selected = null;
    selectedBody = null;
    bodyError = null;
    showVersions = false;
    untrack(() => load(1, true));
    return () => {
      listCtl?.abort();
      bodyCtl?.abort();
      listReq++;
      bodyReq++;
    };
  });

  function onQueryInput(): void {
    page = 1;
    load(1);
  }

  function goPage(nextPage: number): void {
    const clamped = Math.max(1, Math.min(pageCount, nextPage));
    if (clamped === page) return;
    page = clamped;
    load(clamped);
  }
</script>

<div class="schema-host schema">
  {#if error && !loading}
    <div class="empty">
      {#if cluster.schema_registry_url}
        <!-- A registry IS configured: this is a real failure — say so, with Retry. -->
        <LoadState what="schema subjects" {loading} {error} empty onretry={load} />
      {:else}
        <p>{error}</p>
        <p class="muted small">
          Configure a Schema Registry URL on the cluster to browse Avro/Protobuf/JSON schemas.
        </p>
      {/if}
    </div>
  {:else}
    <ListDetail module="brokers" pane="subjects" name="Subjects" open={phoneOpen && !!selected} onback={() => (phoneOpen = false)} empty={!loading && totalSubjects === 0 && !subjectQuery.trim()}>
      {#snippet list()}
        <ListPane count={totalSubjects} {loading} menu={() => [{ label: 'Refresh', icon: 'refresh', action: () => load(page, true) }]} testid="brokers-subjects-list">
          {#if totalSubjects > 0 || subjectQuery.trim()}
            <div class="filter-bar">
              <input
                dir="ltr"
                class="filter-input"
                type="search"
                bind:value={subjectQuery}
                oninput={onQueryInput}
                placeholder="Filter subjects…"
                aria-label="Filter schema subjects"
              />
            </div>
          {/if}
          <div
            class="list"
            class:windowed={tw.active(subjects.length)}
            bind:this={listEl}
            bind:clientHeight={tw.viewH}
            onscroll={tw.onscroll}
          >
            {#if subjects.length === 0 && subjectQuery.trim() && !loading}
              <p class="muted small pad-sm">No matching subjects.</p>
            {:else}
              {#if win.top}<div class="tw-spacer" aria-hidden="true" style="height:{win.top}px"></div>{/if}
              {#each subjects.slice(win.start, win.end) as s (s.subject)}
                {@const sel = selected?.subject === s.subject}
                <div class="side-row two-line" class:selected={sel}>
                  <button type="button" class="side-row-main srow" data-side-row aria-current={sel ? 'true' : undefined} onclick={() => pick(s)}>
                    <span class="side-row-text">
                      <span class="side-row-title sn" title={s.subject}>{s.subject}</span>
                      <span class="side-row-meta">v{s.version} · {s.schema_type} · #{s.id}</span>
                    </span>
                  </button>
                </div>
              {/each}
              {#if win.bottom}<div class="tw-spacer" aria-hidden="true" style="height:{win.bottom}px"></div>{/if}
            {/if}
          </div>
          {#if pageCount > 1}
            <div class="pager">
              <span class="muted small">{pageStart + 1}–{Math.min(pageStart + PAGE_SIZE, totalSubjects)} of {totalSubjects}</span>
              <button
                type="button"
                class="icon-btn"
                disabled={page <= 1 || loading}
                onclick={() => goPage(page - 1)}
                aria-label="Previous subjects page"
                title="Previous page"
              >
                <Icon name="chevronLeft" size={12} />
              </button>
              <span class="muted small">{page}/{pageCount}</span>
              <button
                type="button"
                class="icon-btn"
                disabled={page >= pageCount || loading}
                onclick={() => goPage(page + 1)}
                aria-label="Next subjects page"
                title="Next page"
              >
                <Icon name="chevronRight" size={12} />
              </button>
            </div>
          {/if}
        </ListPane>
      {/snippet}
      <div class="view">
        {#if selected}
          {@const activeSubject = selected}
          <div class="view-head">
            <span class="sn-big">{activeSubject.subject}</span>
            <div class="view-actions">
              <button
                type="button"
                class="icon-btn"
                disabled={!selectedBody || bodyLoading}
                onclick={() => selectedBody && void copyWithToast(prettySchema(selectedBody), 'schema')}
                aria-label="Copy schema"
                title="Copy schema"
              >
                <Icon name="copy" size={13} />
              </button>
              <button
                type="button"
                class="icon-btn"
                disabled={!selectedBody || bodyLoading}
                onclick={() => selectedBody && downloadSchema(selectedBody)}
                aria-label="Download schema"
                title="Download schema"
              >
                <Icon name="download" size={13} />
              </button>
            </div>
            <div class="view-tabs">
              <Tabs
                label="Subject views"
                size="s"
                tabs={[{ id: 'schema', label: 'Schema' }, { id: 'versions', label: 'Versions & Compat' }]}
                value={showVersions ? 'versions' : 'schema'}
                onchange={(id) => (showVersions = id === 'versions')}
              />
            </div>
          </div>
          {#if showVersions}
            <SchemaVersionsPanel cluster={cluster} subject={activeSubject.subject} latest={activeSubject.version} />
          {:else if bodyLoading && !selectedBody}
            <div class="pad-sm"><Skeleton rows={6} label="schema body" /></div>
          {:else if bodyError && !selectedBody}
            <LoadState what="schema body" error={bodyError} empty onretry={() => loadBody(activeSubject.subject, true)} />
          {:else if selectedBody}
            <pre class="payload" dir="ltr">{prettySchema(selectedBody)}</pre>
          {/if}
        {:else if !loading && totalSubjects === 0}
          <EmptyState icon="file" title="No subjects in this registry" body="Subjects appear here once producers register a schema." />
        {/if}
      </div>
    </ListDetail>
  {/if}
</div>

<style>
  .schema-host { display: flex; height: 100%; min-height: 0; min-width: 0; }
  .filter-bar {
    padding: 6px 8px;
    border-bottom: 1px solid var(--border);
  }
  .filter-input {
    width: 100%;
    box-sizing: border-box;
    padding: 4px 8px;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .pad-sm {
    padding: 10px 12px;
    margin: 0;
  }
  /* The windowed scroller fills the list pane's body. */
  .list {
    block-size: 100%;
    overflow-y: auto;
  }
  .pager {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 6px;
    padding: 6px 8px;
    border-top: 1px solid var(--border);
  }
  .sn {
    font-family: var(--font-mono);
  }
  .view {
    min-width: 0;
    flex: 1;
    overflow: hidden;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .view-head {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 14px 0;
    border-bottom: 1px solid var(--border);
    flex-wrap: wrap;
  }
  .view-actions {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .sn-big {
    font-family: var(--font-mono);
    font-size: var(--fs-m);
    font-weight: 600;
    word-break: break-all;
  }
  .view-tabs {
    margin-inline-start: auto;
  }
  .view-tabs :global(.otabs) {
    border-block-end: 0;
  }
  .payload {
    flex: 1;
    overflow: auto;
    margin: 0;
    padding: 14px;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    white-space: pre-wrap;
    word-break: break-word;
  }
  .empty {
    flex: 1;
    padding: 28px;
    text-align: center;
    color: var(--text-dim);
  }
  .muted {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-xs);
  }
</style>
