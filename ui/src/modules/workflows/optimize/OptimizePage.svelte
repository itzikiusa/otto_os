<script lang="ts">
  // Optimize (addendum-chat-optimize.md §2.4–2.5; a lazy chunk): Otto's
  // rule-based draft of a faster version of this workflow — the expected
  // saving from its own runs, what was checked, the changes grouped by what
  // they may change (ticked as the server pre-selects them), what was not
  // offered and why, Before | After and what each step reads and writes.
  // Ticking a change re-asks the server for that selection's draft (the
  // client never builds a graph). Nothing is saved until "Apply as version
  // N…" confirms; a person's credential only (an agent gets 403).
  import { onDestroy, untrack } from 'svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import PageHeader from '../../../lib/components/PageHeader.svelte';
  import PageBody from '../../../lib/components/PageBody.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import { api, ApiError } from '../../../lib/api/client';
  import type { OptimizeDraft, Workflow } from '../../../lib/api/types';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { defaultAgentProvider } from '../../../lib/providers';
  import { router } from '../../../lib/router.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import EditorCanvas from '../editor/EditorCanvas.svelte';
  import ListDetail from '../../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../../lib/components/side/ListPane.svelte';
  import SideSection from '../../../lib/components/side/SideSection.svelte';
  import { formatSeconds } from '../../../lib/metric-format';
  import { clockTime } from '../runs/runWords';
  import { afterMarks, canApply, estimateLines, groupChanges, initialSelection, isPreviewSynced, listingRemovedText, savingText, selectionKey } from './optimizeView';

  let { workflowId }: { workflowId: string } = $props();
  const path = $derived(`/workflows/${encodeURIComponent(workflowId)}/optimize`);
  const phone = $derived(viewport.isPhone);

  let wf = $state.raw<Workflow | null>(null);
  /** The pre-selected answer: the changes and what was not offered. */
  let first = $state.raw<OptimizeDraft | null>(null);
  /** The answer for the current selection: draft graph, estimate, checks. */
  let draft = $state.raw<OptimizeDraft | null>(null);
  let selected = $state.raw<string[]>([]);
  let error = $state<string | null>(null);
  let stale = $state<string | null>(null);
  let rejected = $state(false);
  let applying = $state(false);
  let recalculating = $state(false);
  let previewedKey = $state<string | null>(null);
  let previewError = $state<string | null>(null);
  let previewRetry = $state(0);
  let view = $state<'before' | 'after'>('after');
  let selectedNodeId = $state<string | null>(null);
  let focusRequest = $state.raw<{ id: string; seq: number } | null>(null);
  let focusSeq = 0;
  let notOfferedOpen = $state(false);
  /** Phone: the changes are the page; Preview pushes After + reads/writes. */
  let preview = $state(false);

  let loadSeq = 0;
  let loadAc: AbortController | null = null;
  onDestroy(() => loadAc?.abort());

  async function load(): Promise<void> {
    loadAc?.abort();
    const ac = new AbortController();
    loadAc = ac;
    const seq = ++loadSeq;
    const targetId = workflowId;
    const targetPath = path;
    error = null;
    stale = null;
    rejected = false;
    try {
      const [w, d] = await Promise.all([
        api.get<Workflow>(`/workflows/${encodeURIComponent(targetId)}`, ac.signal),
        api.post<OptimizeDraft>(targetPath, {}, ac.signal),
      ]);
      if (seq !== loadSeq || ac.signal.aborted || workflowId !== targetId) return;
      wf = w;
      first = d;
      draft = d;
      const initSel = initialSelection(d.changes);
      selected = initSel;
      previewedKey = selectionKey(initSel);
      previewError = null;
    } catch (e) {
      if (seq === loadSeq && !ac.signal.aborted) error = loadErrorText(e);
    }
  }
  $effect(() => {
    void workflowId;
    untrack(() => void load());
  });

  // Re-ask for the ticked selection's draft (debounced 300 ms, abortable).
  $effect(() => {
    const ids = [...selected];
    const selKey = selectionKey(ids);
    const base = first;
    const targetPath = path;
    void previewRetry;
    if (!base) return;
    if (selKey === selectionKey(initialSelection(base.changes))) {
      draft = base;
      previewedKey = selKey;
      previewError = null;
      recalculating = false;
      return;
    }
    const ac = new AbortController();
    recalculating = true;
    previewError = null;
    const t = setTimeout(() => {
      api.post<OptimizeDraft>(targetPath, { change_ids: ids }, ac.signal).then(
        (d) => {
          if (!ac.signal.aborted && selectionKey(selected) === selKey) {
            draft = d;
            previewedKey = selKey;
            previewError = null;
            recalculating = false;
          }
        },
        (e) => {
          if (ac.signal.aborted) return;
          if (selectionKey(selected) === selKey) {
            recalculating = false;
            previewError = loadErrorText(e);
          }
        },
      );
    }, 300);
    return () => {
      clearTimeout(t);
      ac.abort();
    };
  });

  const selectedSet = $derived(new Set(selected));
  const toggle = (id: string) => (selected = selectedSet.has(id) ? selected.filter((x) => x !== id) : [...selected, id]);
  const selectSafe = () => { if (first) selected = initialSelection(first.changes); };
  const selectAll = () => { if (first) selected = first.changes.map((c) => c.id); };
  const selectNone = () => { selected = []; };
  function focusNodeChip(id: string): void {
    selectedNodeId = id;
    focusRequest = { id, seq: ++focusSeq };
  }
  const next = $derived((draft?.base_version ?? wf?.version ?? 0) + 1);
  const names = $derived(new Map([...(wf?.graph.nodes ?? []), ...(draft?.draft_graph.nodes ?? [])].map((n) => [n.id, n.name || n.id])));
  const marks = $derived(wf && draft && first ? afterMarks(wf.graph, draft.draft_graph, first.changes, selected) : {});
  const est = $derived(draft ? estimateLines(draft.estimate) : null);
  const groups = $derived(first ? groupChanges(first.changes) : []);
  const renamed = $derived(new Map((draft?.checks.renumbered ?? []).map((r) => [r.node_id, r])));
  const phoneNodes = $derived(draft ? draft.draft_graph.nodes.filter((x) => !x.kind.endsWith('_trigger')) : []);
  const previewSynced = $derived(!!draft && isPreviewSynced(selected, previewedKey, recalculating, previewError));
  const applyDisabled = $derived(!previewSynced || !!stale || applying);
  const applyTitle = $derived(
    !canApply(selected) ? 'Tick at least one change'
      : stale ? 'Check again first'
      : recalculating ? 'Waiting for preview…'
      : previewError ? 'Retry preview before applying'
      : !previewSynced ? 'Preview out of date'
      : undefined,
  );

  let destroyed = false;
  $effect(() => () => { destroyed = true; });

  async function apply(): Promise<void> {
    if (!wf || !draft || !previewSynced || applying || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetWfId = workflowId;
    const targetPath = path;
    const targetName = wf.name;
    const base = draft.base_version;
    const snapSelected = [...selected];
    const n = snapSelected.length;
    const ok = await confirmer.ask(
      `${n} ${n === 1 ? 'change' : 'changes'}. Version ${base} stays in Versions and can be restored. Runs already started keep version ${base}; the next run — including from Slack — uses version ${next}.`,
      { title: `Save as version ${next} of ${targetName}?`, confirmLabel: `Save version ${next}` },
    );
    if (!ok || applying || (typeof destroyed === 'boolean' && destroyed) || workflowId !== targetWfId) return;
    applying = true;
    try {
      const saved = await api.post<Workflow>(`${targetPath}/apply`, { base_version: base, change_ids: snapSelected });
      if ((typeof destroyed === 'boolean' && destroyed) || workflowId !== targetWfId) return;
      toasts.success(`Saved version ${saved?.version ?? next}`);
      router.go(`workflows/${encodeURIComponent(targetWfId)}`);
    } catch (e) {
      if ((typeof destroyed === 'boolean' && destroyed) || workflowId !== targetWfId) return;
      if (e instanceof ApiError && e.status === 409) {
        const now = await api.get<Workflow>(`/workflows/${encodeURIComponent(targetWfId)}`).catch(() => null);
        if ((typeof destroyed === 'boolean' && destroyed) || workflowId !== targetWfId) return;
        stale = now ? `${now.name} changed (version ${now.version} saved at ${clockTime(now.updated_at)}).` : `${targetName} changed since this draft.`;
      } else if (e instanceof ApiError && e.status === 422) rejected = true;
      else if (e instanceof ApiError && e.status === 403) toasts.error('Only a person can apply this draft.');
      else toastError('Couldn’t save the optimized version', e);
    } finally {
      applying = false;
    }
  }
  const back = () => router.go(`workflows/${encodeURIComponent(workflowId)}`);
</script>

<PageHeader title="Optimize" crumbs={phone || !wf ? [] : [{ label: wf.name, onclick: back }]}
  more={phone ? () => [{ label: 'Discard', icon: 'x', action: back }] : undefined}>
  {#snippet actions()}
    {#if !phone}<button type="button" class="btn" onclick={back}>Discard</button>{/if}
    <button type="button" class="btn primary" data-testid="wf-opt-apply" disabled={applyDisabled}
      title={applyTitle} onclick={() => void apply()}>
      {applying ? 'Saving…' : `Apply as version ${next}…`}
    </button>
  {/snippet}
</PageHeader>
<PageBody fill padded={false}>
  {#if !wf || !draft || !first}
    <LoadState what="this workflow’s draft" errorTitle="Couldn’t check this workflow" variant="page" loading={!error} {error} empty onretry={() => void load()} />
  {:else}
    <ListDetail module="workflows" pane="optimize" name="Changes" wide open={preview} onback={() => (preview = false)} testid="wf-opt-page">
      {#snippet list()}
        {#if first && draft}
        <ListPane
          count={first.changes.length}
          primary={viewport.navDrawer && !applyDisabled ? { icon: 'check', label: `Apply as version ${next}…`, onclick: () => void apply() } : undefined}
          menu={viewport.navDrawer ? () => [{ label: 'Preview the faster version', icon: 'eye', action: () => (preview = true) }] : undefined}
        >
          <div class="opt-top">
            {#if stale || rejected}
              <p class="banner" use:announceShown={{ text: stale ?? 'A change no longer passes its checks.' }}>{stale ?? 'A change no longer passes its checks.'} <button type="button" class="btn small" onclick={() => void load()}>Check again</button></p>
            {/if}
            {#if previewError}
              <LoadState what="this selection’s preview" variant="compact" error={previewError} empty onretry={() => previewRetry++} />
            {/if}
            <section class="opt-card" data-testid="wf-opt-estimate">
              {#if recalculating}
                <p class="recalc"><span class="spinner" style="--spinner-size: 11px" aria-hidden="true"></span>Recalculating…</p>
              {/if}
              {#if est?.none}<p class="dim">{est.none}</p>
              {:else if est}<p class="big">Expected: {est.typical}</p><p class="dim">{[est.slow, est.basis].filter(Boolean).join(' · ')}</p>{/if}
              {#if first.changes.some(c => c.excess_ms != null)}
                <p class="dim">Each group ranks steps by total time above their median for the same version, path and repository count. Savings are estimates.</p>
              {/if}
              {#if !est?.none && draft.estimate.note}<p class="dim">{draft.estimate.note}</p>{/if}
            </section>
            <p class="checks" data-testid="wf-opt-checks">
              <Icon name="check" size={12} />Checked: valid · step numbers that prompts mention are unchanged · every file a step reads is still written before it · outward steps keep their order.
              {#each draft.checks.warnings as w, i (i)}<span class="warn">{w}</span>{/each}
            </p>
            {#if !groups.length}
              <EmptyState variant="panel" icon="zap" title="No faster version found" body="Each step needs the one before it, and no step matches a pattern Otto can replace with a built-in step." />
            {:else}
              <div class="sel-bar" role="group" aria-label="Change selection">
                <button type="button" class="btn small ghost" onclick={selectSafe}>Safe only</button>
                <button type="button" class="btn small ghost" onclick={selectAll}>All</button>
                <button type="button" class="btn small ghost" onclick={selectNone}>None</button>
              </div>
            {/if}
          </div>
          {#each groups as g (g.effect)}
            <SideSection title={g.label} count={g.changes.length} foldable={false}>
              {#each g.changes as c (c.id)}
                {@const on = selectedSet.has(c.id)}
                <div class="side-row opt-change" class:selected={on} data-testid="wf-opt-change" data-change-id={c.id} data-rule={c.rule} data-effect={c.effect} data-preselected={c.preselected}>
                  <label class="side-row-main opt-row">
                    <input type="checkbox" data-side-row checked={on} onchange={() => toggle(c.id)} />
                    <span class="side-row-text">
                      <span class="side-row-title" dir="auto">{c.title}</span>
                      <span class="why" dir="auto">{c.why}</span>
                      {#if c.excess_ms != null && c.comparable_runs}
                        <span class="why">{formatSeconds(c.excess_ms / 1000)} above median across {c.comparable_runs} comparable runs</span>
                      {/if}
                      <span class="chips">
                        {#each c.nodes as id (id)}
                          {#if phone}<Badge label={names.get(id) ?? id} />
                          {:else}<button type="button" class="chip" aria-pressed={selectedNodeId === id} onclick={(e) => { e.preventDefault(); e.stopPropagation(); focusNodeChip(id); }}>
                            {names.get(id) ?? id}
                          </button>{/if}
                        {/each}
                      </span>
                    </span>
                    {#if savingText(c.saving_ms)}<span class="side-row-trailing saving">{savingText(c.saving_ms)}</span>{/if}
                  </label>
                </div>
              {/each}
            </SideSection>
          {/each}
          {#if first.not_offered.length}
            <div data-testid="wf-opt-not-offered">
              <SideSection title="Not offered" count={first.not_offered.length} bind:open={notOfferedOpen}>
                <ul class="not-offered">{#each first.not_offered as n, i (i)}<li><span class="title" dir="auto">{n.nodes.map((id) => names.get(id) ?? id).join(', ')}</span><p class="why" dir="auto">{n.reason}</p></li>{/each}</ul>
              </SideSection>
            </div>
          {/if}
        </ListPane>
        {/if}
      {/snippet}

      <div class="main">
        {#if phone}
          <h3>After</h3>
          <ol class="outline" data-testid="wf-opt-canvas" data-view="after">
            {#each phoneNodes as n (n.id)}
              <li><span class="ellipsis" dir="auto">{n.name || n.id}</span>{#if marks[n.id]}<span class="mark">{marks[n.id]}</span>{/if}</li>
            {/each}
          </ol>
        {:else}
          <Tabs label="Before or after" tabs={[{ id: 'before', label: 'Before' }, { id: 'after', label: 'After' }]} value={view} onchange={(v) => (view = v)} idBase="wf-opt" />
          <div class="canvas" role="tabpanel" id="wf-opt-panel-{view}" aria-labelledby="wf-opt-tab-{view}" data-testid="wf-opt-canvas" data-view={view}>
            <EditorCanvas graph={view === 'after' ? draft.draft_graph : wf.graph} readOnly marks={view === 'after' ? marks : {}} selectedId={selectedNodeId} selectedEdgeId={null} {focusRequest}
              defaultProvider={defaultAgentProvider()} onselect={(id) => (selectedNodeId = id)} onedgeselect={() => {}} onconnect={() => {}} ondeletenode={() => {}} ondeleteedge={() => {}} />
          </div>
        {/if}
        <h3>What each step reads and writes</h3>
        <div class="io-wrap">
          <table class="io" data-testid="wf-opt-io">
            <thead><tr><th scope="col">Step</th><th scope="col">Reads</th><th scope="col">Writes</th></tr></thead>
            <tbody>
              {#each draft.checks.files as f (f.node_id)}
                {@const rn = renamed.get(f.node_id)}
                {@const readsAdded = f.reads_added.length ? new Set(f.reads_added) : null}
                <tr>
                  <th scope="row" dir="auto">{names.get(f.node_id) ?? f.node_id}{#if rn}<span class="dim"> · {rn.from} → {rn.to}</span>{/if}</th>
                  <td>{#each f.reads as r (r)}<span class="file" class:added={readsAdded?.has(r) ?? false}>{r}</span>{/each}
                    {#if f.listing_removed.length}<span class="dim gone">{listingRemovedText(f.listing_removed)}</span>{/if}</td>
                  <td>{#each f.writes as w (w)}<span class="file">{w}</span>{/each}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      </div>
    </ListDetail>
  {/if}
</PageBody>

<style>
  .main {
    font-variant-numeric: tabular-nums;
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    flex: 1;
    min-block-size: 0;
    min-inline-size: 0;
    overflow-y: auto;
    padding: var(--sp-6);
  }
  .opt-top {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    padding: var(--sp-2) var(--sp-2) var(--sp-4);
  }
  .canvas {
    display: flex;
    flex: none;
    block-size: 420px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
  }
  .opt-card {
    padding: var(--sp-5);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .big {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  .dim,
  .why {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .checks {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .checks :global(svg) {
    vertical-align: -2px;
    margin-inline-end: var(--sp-2);
  }
  .warn {
    display: block;
    margin-block-start: var(--sp-2);
    color: var(--warning);
  }
  .banner {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-4);
    margin: 0;
    padding: var(--sp-4) var(--sp-5);
    border-radius: var(--radius-m);
    background: var(--warning-soft);
    font-size: var(--fs-m);
  }
  h3 {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    margin: var(--sp-4) 0 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .not-offered,
  .outline {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .not-offered li,
  .outline li {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding: var(--sp-3) var(--sp-4);
  }
  .outline li {
    flex-direction: row;
    align-items: center;
    gap: var(--sp-4);
    min-block-size: 44px;
    padding-inline: 0;
    border-block-start: 1px solid var(--border);
  }
  /* A change row on the shared row look: the checkbox is the focusable row. */
  .opt-row {
    align-items: flex-start;
    padding-block: var(--sp-3);
  }
  .opt-row input {
    flex: none;
    inline-size: 16px;
    block-size: 16px;
    margin-block-start: 2px;
  }
  .why {
    white-space: normal;
  }
  .title {
    font-size: var(--fs-m);
  }
  .saving {
    font-size: var(--fs-s);
    font-variant-numeric: tabular-nums;
    color: var(--success);
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-2);
    margin-block-start: var(--sp-2);
  }
  .sel-bar {
    display: flex;
    align-items: center;
    gap: var(--sp-1);
  }
  .recalc {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    margin: 0 0 var(--sp-2);
    font-size: var(--fs-xs);
    color: var(--accent-text);
  }
  .mark {
    font-size: var(--fs-xs);
    color: var(--warning);
  }
  .io-wrap {
    overflow-x: auto;
  }
  .io {
    inline-size: 100%;
    border-collapse: collapse;
    font-size: var(--fs-s);
  }
  .io th,
  .io td {
    padding: var(--sp-3) var(--sp-4);
    border-block-end: 1px solid var(--border);
    text-align: start;
    vertical-align: top;
  }
  .file {
    display: inline-block;
    margin-inline-end: var(--sp-3);
    font-family: var(--font-mono);
  }
  .file.added {
    background: var(--warning-soft);
  }
  /* Its own line under the files the step reads. */
  .gone {
    display: block;
  }
  @media (max-width: 640px) {
    .main {
    font-variant-numeric: tabular-nums;
      padding: var(--sp-5);
    }
  }
  @media (pointer: coarse) {
    .opt-row input {
      inline-size: 20px;
      block-size: 20px;
    }
  }
</style>
