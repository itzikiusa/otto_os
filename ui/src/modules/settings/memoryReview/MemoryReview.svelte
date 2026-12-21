<script lang="ts">
  // Remembered material for one workspace (X7 suggestion review, X8 inspect /
  // correct / forget) over the existing memory API. A suggestion is only a
  // draft here: rejecting it sends nothing, approving sends one POST with the
  // scope chosen. Forgetting is a soft delete with Undo; source documents are
  // never touched.
  import Modal from '../../../lib/components/Modal.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import type { Memory, MemoryHit } from '../../../lib/api/types/memory';
  import { memoryReviewApi as mapi, type ApiRecallRehearsalResult } from './memoryReviewApi';
  import {
    CATEGORIES, STORABLE, appliedOf, categoryOfMemory, conflictOf, expiryOf, newMemoryOf, previewOf, provenanceOf,
    suggestionProblems, unavailableRefs, type Suggestion,
  } from './memoryReviewModel.ts';
  import {
    explainRecallSearchTerms,
    type WorkspaceMemoryRecord,
  } from '../../../lib/contextMemory';

  interface Props { workspaceId: string; workspaceName: string; onclose: () => void }
  let { workspaceId, workspaceName, onclose }: Props = $props();

  const TABS = [
    { id: 'remembered', label: 'Remembered' },
    { id: 'suggest', label: 'Suggest a memory', testid: 'mr-tab-suggest' },
    { id: 'rehearse', label: 'Rehearse recall', testid: 'mr-tab-rehearse' },
  ] as const;
  let tab = $state<'remembered' | 'suggest' | 'rehearse'>('remembered');
  let rehearsalPrompt = $state('');
  let rehearsalBudget = $state(1500);

  function toMemoryRecord(m: Memory): WorkspaceMemoryRecord {
    return {
      id: m.id,
      workspaceId: m.workspace_id,
      recordType: m.record_type === 'scratch' ? 'scratch' : m.record_type === 'chunk' ? 'chunk' : 'item',
      kind: m.kind,
      title: m.title,
      body: m.body,
      tags: m.tags,
      entities: m.entities,
      sourceKind: m.source_kind,
      sourceRef: m.source_ref ?? undefined,
      visibility: m.visibility === 'private' ? 'private' : 'shared',
      state: m.state,
      active: m.active,
      version: m.version,
      confidence: m.confidence,
      salience: m.salience,
      createdBy: m.created_by,
      createdAt: m.created_at,
      updatedAt: m.updated_at,
      accessCount: m.access_count,
    };
  }

  let rehearsalResult = $state.raw<ApiRecallRehearsalResult | null>(null);
  let rehearsalLoading = $state(false);
  let rehearsalErr = $state('');
  let rehearsalReqId = 0;

  // OT-07.19: Rehearse recall via the workspace-scoped server endpoint
  // independently of the Remembered-list search filter (`rows` / `q`).
  async function runRehearsal(): Promise<void> {
    const reqId = ++rehearsalReqId;
    const prompt = rehearsalPrompt.trim();
    rehearsalErr = '';
    if (!prompt) {
      rehearsalResult = null;
      rehearsalLoading = false;
      return;
    }
    rehearsalLoading = true;
    try {
      const res = await mapi.rehearse(workspaceId, {
        prompt,
        token_budget: Math.max(100, Number(rehearsalBudget) || 1500),
        k: 10,
      });
      if (reqId !== rehearsalReqId) return;
      rehearsalResult = res;
    } catch (e) {
      if (reqId === rehearsalReqId) {
        rehearsalErr = loadErrorText(e);
        rehearsalResult = null;
      }
    } finally {
      if (reqId === rehearsalReqId) rehearsalLoading = false;
    }
  }

  $effect(() => {
    if (tab !== 'rehearse') return;
    void rehearsalPrompt;
    void rehearsalBudget;
    void workspaceId;
    const timer = setTimeout(() => { void runRehearsal(); }, 120);
    return () => clearTimeout(timer);
  });

  // OT-07.20: Preserve server-returned match reasons (`term_match` / `keyword`)
  // from `/memory/search` so Settings displays the exact matched terms returned
  // by retrieval rather than recomputing with a mismatched filter.
  let searchHitsById = $state.raw<Record<string, MemoryHit>>({});

  function formatMatchExplanation(m: Memory): string {
    const hit = searchHitsById[m.id];
    if (hit) {
      const termMatches = (hit.reasons ?? [])
        .filter((r) => r.kind === 'term_match')
        .map((r) => r.detail);
      if (termMatches.length > 0) return termMatches.join(' · ');
      const keyword = (hit.reasons ?? []).find((r) => r.kind === 'keyword')?.detail;
      if (keyword) return keyword;
      if (hit.why && hit.why.length > 0) return hit.why.join(' · ');
    }
    return explainRecallSearchTerms(searched, toMemoryRecord(m)).summary;
  }

  let rows = $state.raw<Memory[] | null>(null);
  let loadErr = $state('');
  let q = $state('');
  let searched = $state('');
  let busy = $state(false);
  let message = $state('');
  /** The one in-dialog result line (replaces per-action toasts, which stacked
   *  over the dialog on a phone). Errors stay in `message`; Undo stays here. */
  let notice = $state('');
  const quote = (t: string) => '“' + (t || 'Untitled') + '”';
  const inScope = () => ws.currentId === workspaceId;

  let loadReqId = 0;
  async function load(): Promise<void> {
    const reqId = ++loadReqId;
    const query = q.trim();
    loadErr = '';
    try {
      if (query) {
        const hits = await mapi.search(workspaceId, query);
        if (reqId !== loadReqId) return;
        const byId: Record<string, MemoryHit> = {};
        for (const h of hits) byId[h.memory.id] = h;
        searchHitsById = byId;
        rows = hits.map((h) => h.memory);
        searched = query;
      } else {
        const next = await mapi.list(workspaceId);
        if (reqId !== loadReqId) return;
        searchHitsById = {};
        rows = next;
        searched = '';
      }
    } catch (e) { if (reqId === loadReqId) loadErr = loadErrorText(e); }
  }
  $effect.pre(() => { if (rows === null && !loadErr) void load(); });

  const suggested = $derived((rows ?? []).filter((m) => m.state === 'suggested' && m.active));
  const live = $derived((rows ?? []).filter((m) => m.active && m.state !== 'suggested'));

  async function act<T>(fn: () => Promise<T>): Promise<T | null> {
    if (!inScope()) { message = 'This list belongs to another workspace. Switch back to it to change anything.'; return null; }
    busy = true; message = ''; notice = '';
    try { return await fn(); }
    catch (e) { message = 'That change didn’t save: ' + loadErrorText(e); return null; }
    finally { busy = false; }
  }
  const replace = (m: Memory) => { rows = (rows ?? []).map((r) => (r.id === m.id ? m : r)); };

  // --- edit ------------------------------------------------------------------
  let editing = $state('');
  let etitle = $state('');
  let ebody = $state('');
  function startEdit(m: Memory): void { editing = m.id; etitle = m.title; ebody = m.body; }
  async function saveEdit(m: Memory): Promise<void> {
    const r = await act(() => mapi.patch(workspaceId, m.id, { title: etitle.trim(), body: ebody.trim() }));
    if (r) { replace(r); editing = ''; notice = 'Corrected ' + quote(r.title) + '. Sessions use the new text from their next search.'; }
  }

  // --- state + forget --------------------------------------------------------
  async function setState(m: Memory, state: Memory['state']): Promise<void> {
    const r = await act(() => mapi.setState(workspaceId, m.id, state));
    if (r) { replace(r); notice = (state === 'accepted' ? 'Approved ' : 'Marked stale: ') + quote(r.title) + '.'; }
  }
  let asking = $state('');
  let undo = $state<{ id: string; title: string; token: string } | null>(null);
  async function forget(m: Memory): Promise<void> {
    asking = '';
    const r = await act(() => mapi.forget(workspaceId, m.id));
    if (!r) return;
    rows = (rows ?? []).filter((x) => x.id !== m.id);
    undo = { id: m.id, title: m.title, token: r.undo_token };
    notice = 'Forgot ' + quote(m.title) + '. Source documents are unchanged.';
  }
  async function undoForget(): Promise<void> {
    const u = undo;
    if (!u) return;
    const r = await act(() => mapi.undo(workspaceId, u.id, u.token));
    if (r) { rows = [r, ...(rows ?? []).filter((x) => x.id !== r.id)]; undo = null; notice = 'Restored ' + quote(r.title) + '.'; }
  }

  // --- suggestion (X7) ---------------------------------------------------------
  const blank = (): Suggestion => ({ title: '', body: '', why: '', source: '', category: 'decision' });
  let s = $state<Suggestion>(blank());
  let showProblems = $state(false);
  const problems = $derived(suggestionProblems(s));
  const preview = $derived(previewOf(s, workspaceName));
  function reject(): void { s = blank(); showProblems = false; notice = 'Suggestion discarded. Nothing was stored.'; }
  async function approve(): Promise<void> {
    showProblems = true;
    if (problems.length) return;
    const r = await act(() => mapi.create(workspaceId, newMemoryOf(s)));
    if (!r) return;
    rows = [r, ...(rows ?? []).filter((x) => x.id !== r.id)];
    s = blank(); showProblems = false; tab = 'remembered';
    notice = 'Remembered ' + quote(r.title) + ' in this workspace only.';
  }
</script>

{#snippet item(m: Memory)}
  {@const c = categoryOfMemory(m)}
  {@const conflict = conflictOf(m)}
  {@const missing = unavailableRefs(m)}
  {@const missingSet = new Set(missing)}
  <li class="mr-item" data-testid={'mr-item-' + m.id}>
    {#if editing === m.id}
      <label class="mr-f"><span>Title</span><input type="text" dir="auto" bind:value={etitle} data-testid="mr-edit-title" /></label>
      <label class="mr-f"><span>Text</span><textarea dir="auto" rows="4" bind:value={ebody} data-testid="mr-edit-body"></textarea></label>
      <div class="mr-row"><span class="mr-grow"></span>
        <button type="button" class="btn" onclick={() => (editing = '')}>Cancel</button>
        <button type="button" class="btn primary" disabled={busy || !ebody.trim()} onclick={() => saveEdit(m)} data-testid="mr-edit-save">Save correction</button></div>
    {:else}
      <div class="mr-row">
        <strong class="mr-title">{m.title || 'Untitled'}</strong>
        <span class="mr-tag">{c.label}</span>
        {#if m.state !== 'accepted'}<span class="mr-tag warn">{m.state}</span>{/if}
        <span class="mr-grow"></span>
        {#if m.state === 'suggested'}
          <button type="button" class="btn small primary" disabled={busy} onclick={() => setState(m, 'accepted')} data-testid="mr-accept">Approve</button>
          <button type="button" class="btn small" disabled={busy} onclick={() => forget(m)} data-testid="mr-reject">Reject</button>
        {:else}
          <button type="button" class="btn small" disabled={busy} onclick={() => startEdit(m)} data-testid="mr-edit">Correct</button>
          {#if m.state === 'accepted'}<button type="button" class="btn small ghost" disabled={busy} onclick={() => setState(m, 'stale')}>Mark stale</button>{/if}
          {#if asking === m.id}
            <button type="button" class="btn small" onclick={() => (asking = '')}>Keep</button>
            <button type="button" class="btn small danger-solid" disabled={busy} onclick={() => forget(m)} data-testid="mr-forget-yes">Forget</button>
          {:else}
            <button type="button" class="btn small ghost" onclick={() => (asking = m.id)} data-testid="mr-forget"><Icon name="trash" size={12} /> Forget…</button>
          {/if}
        {/if}
      </div>
      <p class="mr-body" dir="auto">{m.body}</p>
      <dl class="mr-meta">
        <dt>Readable by</dt><dd>{c.readers}</dd>
        <dt>From</dt><dd>{provenanceOf(m) || 'unknown'}</dd>
        <dt>Applied</dt><dd data-testid="mr-applied">{appliedOf(m)}</dd>
        <dt>Expiry</dt><dd>{expiryOf(m)}</dd>
        {#if searched}
          <dt>Why matched</dt><dd data-testid="mr-why-matched">{formatMatchExplanation(m)}</dd>
        {/if}
        {#if conflict}<dt>Conflict</dt><dd data-testid="mr-conflict">{conflict}</dd>{/if}
        {#if m.refs.length}<dt>References</dt><dd>{#each m.refs as r, i (i)}<span class="mr-ref" class:gone={missingSet.has(r)}>{r.label || r.ref || 'reference'}{missingSet.has(r) ? ' — unavailable; correct or forget this memory' : ''}</span>{/each}</dd>{/if}
      </dl>
      {#if asking === m.id}<p class="mr-dim" data-testid="mr-forget-ask">Sessions stop seeing it at their next search. The documents it came from are not changed. You can undo.</p>{/if}
    {/if}
  </li>
{/snippet}

<Modal title="Remembered material" width={780} onclose={onclose}>
  <div class="mr" data-testid="mr">
    <p class="mr-dim">Workspace memory for <strong>{workspaceName}</strong>. Nothing here is captured in the background; other workspaces never see it.</p>
    <Tabs label="Memory" idBase="mr" tabs={TABS} value={tab} onchange={(id) => (tab = id)} />
    <div role="tabpanel" id="mr-panel-{tab}" aria-labelledby="mr-tab-{tab}" class="mr">
    {#if message}<p class="mr-err" data-testid="mr-error" use:announceShown={{ text: message, assertive: true }}>{message}</p>{/if}

    {#if tab === 'remembered'}
      <form class="mr-row" onsubmit={(e) => { e.preventDefault(); void load(); }}>
        <input class="mr-search" type="search" dir="auto" bind:value={q} placeholder="Search memory" aria-label="Search memory" data-testid="mr-search" />
        <button type="submit" class="btn">Search</button>
      </form>
      <LoadState what="remembered material" loading={rows === null && !loadErr} error={loadErr || null} onretry={load}>
        {#if suggested.length}
          <h3>Waiting for review</h3>
          <ul class="mr-list" data-testid="mr-suggested">{#each suggested as m (m.id)}{@render item(m)}{/each}</ul>
        {/if}
        <h3>{searched ? 'Results for “' + searched + '”' : 'Remembered'}</h3>
        <ul class="mr-list" data-testid="mr-list">
          {#each live as m (m.id)}{@render item(m)}{:else}<li class="mr-dim">{searched ? 'Nothing matches.' : 'Nothing remembered yet.'}</li>{/each}
        </ul>
      </LoadState>
      <details class="mr-kinds"><summary>What is remembered where</summary>
        <table><thead><tr><th>Kind</th><th>Readable by</th><th>Where</th></tr></thead>
          <tbody>{#each CATEGORIES as c (c.id)}<tr><td>{c.label}</td><td>{c.readers}</td><td>{c.where}</td></tr>{/each}</tbody></table>
      </details>
    {:else if tab === 'suggest'}
      <div class="mr-sug" data-testid="mr-suggest">
        <label class="mr-f"><span>Kind</span>
          <select bind:value={s.category} data-testid="mr-s-kind">{#each STORABLE as c (c.id)}<option value={c.id}>{c.label}</option>{/each}</select></label>
        <label class="mr-f"><span>Title</span><input type="text" dir="auto" bind:value={s.title} data-testid="mr-s-title" /></label>
        <label class="mr-f"><span>What to remember</span><textarea dir="auto" rows="3" bind:value={s.body} data-testid="mr-s-body"></textarea></label>
        <label class="mr-f"><span>Why it matters</span><input type="text" dir="auto" bind:value={s.why} data-testid="mr-s-why" /></label>
        <label class="mr-f"><span>Where it came from</span><input type="text" dir="auto" bind:value={s.source} placeholder="Review of PR 42, session “deploy fix”…" data-testid="mr-s-source" /></label>
        <section aria-labelledby="mr-pv-h">
          <h3 id="mr-pv-h">Preview</h3>
          <ul class="mr-pv" data-testid="mr-s-preview">{#each preview as l (l)}<li>{l}</li>{/each}</ul>
        </section>
        {#if showProblems && problems.length}<p class="mr-err" data-testid="mr-s-problems" use:announceShown={{ text: problems.join('. ') }}>{problems.join(' · ')}</p>{/if}
      </div>
    {:else}
      <form class="mr-rehearse" data-testid="mr-rehearse" onsubmit={(e) => { e.preventDefault(); void runRehearsal(); }}>
        <p class="mr-dim">Dry-run a sample prompt against this workspace’s full scoped memory to see what would be recalled and why. No access counts or state are modified.</p>
        <label class="mr-f">
          <span>Sample prompt</span>
          <textarea dir="auto" rows="2" bind:value={rehearsalPrompt} placeholder="e.g. How should we handle checkout-timeout retries?" data-testid="mr-rehearse-prompt"></textarea>
        </label>
        <div class="mr-row">
          <label class="mr-f mr-budget">
            <span>Token budget</span>
            <input type="number" min="100" max="8000" step="100" bind:value={rehearsalBudget} data-testid="mr-rehearse-budget" />
          </label>
          <button type="submit" class="btn small" disabled={rehearsalLoading || !rehearsalPrompt.trim()} data-testid="mr-rehearse-run">
            {rehearsalLoading ? 'Rehearsing…' : 'Rehearse'}
          </button>
        </div>
        {#if rehearsalErr}
          <p class="mr-err" data-testid="mr-rehearse-err">{rehearsalErr}</p>
        {/if}
        {#if rehearsalResult}
          {#if rehearsalResult.extracted_terms.length > 0}
            <p class="mr-dim">Search terms: <span class="mono">{rehearsalResult.extracted_terms.join(', ')}</span></p>
          {/if}
          <h3>Would recall ({rehearsalResult.selected.length} · {rehearsalResult.total_tokens_used}/{rehearsalResult.token_budget} tokens)</h3>
          <ul class="mr-list" data-testid="mr-rehearse-selected">
            {#each rehearsalResult.selected as hit (hit.memory_id)}
              <li class="mr-item">
                <div class="mr-row">
                  <strong class="mr-title">{hit.title || 'Untitled'}</strong>
                  {#if hit.canonical}<span class="mr-tag">Canonical</span>{/if}
                  <span class="mr-dim">~{hit.estimated_tokens} tok</span>
                </div>
                <p class="mr-dim">{hit.explanation.summary}</p>
              </li>
            {:else}
              <li class="mr-dim">No workspace memories matched in title or body.</li>
            {/each}
          </ul>
          {#if rehearsalResult.skipped.length > 0}
            <details class="mr-kinds">
              <summary>Not selected ({rehearsalResult.skipped.length})</summary>
              <ul class="mr-list">
                {#each rehearsalResult.skipped as skip (skip.memory_id)}
                  <li class="mr-dim"><strong>{skip.title || 'Untitled'}</strong> — {skip.excluded_reason ?? 'not selected'}</li>
                {/each}
              </ul>
            </details>
          {/if}
        {:else if !rehearsalLoading}
          <p class="mr-dim">{rehearsalPrompt.trim() ? 'Run rehearsal to preview recall.' : 'Enter a sample prompt above to rehearse recall.'}</p>
        {/if}
      </form>
    {/if}
    </div>
  </div>
  {#snippet footer()}
    <div class="mr-status" data-testid="mr-status">
      <span role="status" aria-live="polite" data-testid="mr-notice">{notice}</span>
      {#if undo}<button type="button" class="btn small" disabled={busy} onclick={undoForget} data-testid="mr-undo">Undo forget of {quote(undo.title)}</button>{/if}
    </div>
    {#if tab === 'suggest'}
      <button type="button" class="btn" onclick={reject} data-testid="mr-s-reject">Reject</button>
      <span class="mr-grow"></span>
      <button type="button" class="btn primary" disabled={busy} onclick={approve} data-testid="mr-s-approve">Approve and remember</button>
    {:else}
      <span class="mr-grow"></span>
      <button type="button" class="btn" onclick={onclose}>Close</button>
    {/if}
  {/snippet}
</Modal>

<style>
  .mr { display: flex; flex-direction: column; gap: var(--sp-3); min-inline-size: 0; }
  h3 { margin: var(--sp-2) 0 0; font-size: var(--fs-m); font-weight: 600; }
  .mr-dim { margin: 0; color: var(--text-dim); font-size: var(--fs-s); }
  .mr-err { margin: 0; color: var(--danger); font-size: var(--fs-s); }
  .mr-row { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); }
  .mr-grow { flex: 1; }
  .mr-search { flex: 1 1 200px; min-inline-size: 0; }
  .mr-search, .mr-f input, .mr-f select, .mr-f textarea {
    padding: 6px 8px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text); font: inherit; font-size: var(--fs-m);
  }
  .mr-f { display: flex; flex-direction: column; gap: var(--sp-1); font-size: var(--fs-s); }
  .mr-list, .mr-pv { display: flex; flex-direction: column; gap: var(--sp-2); margin: 0; padding: 0; list-style: none; }
  .mr-pv li { font-size: var(--fs-s); }
  .mr-item { display: flex; flex-direction: column; gap: var(--sp-2); padding: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius-m); }
  .mr-title { overflow-wrap: anywhere; }
  .mr-tag { padding: 1px 8px; border-radius: var(--radius-s); background: var(--info-soft); font-size: var(--fs-s); }
  .mr-tag.warn { background: var(--warning-soft); }
  .mr-body { margin: 0; white-space: pre-wrap; overflow-wrap: anywhere; font-size: var(--fs-m); }
  .mr-meta { display: grid; grid-template-columns: max-content 1fr; gap: 2px var(--sp-3); margin: 0; font-size: var(--fs-s); }
  .mr-meta dt { color: var(--text-dim); }
  .mr-meta dd { margin: 0; overflow-wrap: anywhere; }
  .mr-ref { display: block; }
  .mr-ref.gone { color: var(--warning); }
  .mr-status { display: flex; flex: 1 1 100%; flex-wrap: wrap; align-items: center; gap: var(--sp-2); min-inline-size: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .mr-status:empty, .mr-status:has(> [data-testid="mr-notice"]:empty):not(:has(button)) { display: none; }
  .mr-sug, .mr-rehearse { display: flex; flex-direction: column; gap: var(--sp-3); }
  .mr-budget { max-inline-size: 160px; }
  .mr-kinds summary { cursor: pointer; font-size: var(--fs-s); }
  .mr-kinds table { inline-size: 100%; border-collapse: collapse; font-size: var(--fs-s); }
  .mr-kinds th, .mr-kinds td { padding: 4px 6px; border-block-end: 1px solid var(--border); text-align: start; vertical-align: top; }
</style>
