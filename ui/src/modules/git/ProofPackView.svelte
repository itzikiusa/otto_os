<script lang="ts">
  // The Proof Pack modal: assembles GET /reviews/{id}/proof-pack (summary counts +
  // every finding's evidence/reasoning/artifacts + its event timeline + the repo
  // rules generated from this review), and offers Export which persists a markdown
  // snapshot (POST .../proof-pack/export) and lets the user copy it.
  import { getProofPack, exportProofPack } from '../../lib/api/client';
  import { toastError } from '../../lib/toastError';
  import { severityLabel, sentenceCase } from '../../lib/labels';
  import { loadErrorText } from '../../lib/loadError';
  import type { ReviewProofPack, Finding, FindingEvent } from '../../lib/api/types';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import { cueSource } from '../../lib/liveCues';
  import { useResourceSync } from '../../lib/resourceSync.svelte';

  interface Props {
    reviewId: string;
    onclose: () => void;
  }
  let { reviewId, onclose }: Props = $props();

  let pack: ReviewProofPack | null = $state.raw(null);
  let loading = $state(true);
  let loadErr = $state('');
  let exporting = $state(false);
  let exportedMd = $state('');
  let loadGeneration = 0;
  let followSeq = 0;

  $effect(() => {
    void load(reviewId);
    return () => { loadGeneration++; };
  });

  async function load(rid: string): Promise<void> {
    const generation = ++loadGeneration;
    loading = true;
    loadErr = '';
    pack = null;
    exportedMd = '';
    exporting = false;
    try {
      const result = await getProofPack(rid);
      if (generation === loadGeneration) pack = result;
    } catch (e) {
      if (generation === loadGeneration) loadErr = loadErrorText(e);
    } finally {
      if (generation === loadGeneration) loading = false;
    }
  }

  // A finding triaged, or a repo rule switched, in another window. The exported
  // snapshot stays as exported; a failed background read keeps the pack.
  useResourceSync({
    kinds: ['workspace_context'],
    source: cueSource({ finding_updated: (ev) => (ev.review_id === reviewId ? 'workspace_context' : null) }),
    refetch: () => follow(reviewId),
  });
  async function follow(rid: string): Promise<void> {
    if (loading) return;
    const generation = loadGeneration;
    const seq = ++followSeq;
    try {
      const result = await getProofPack(rid);
      if (generation !== loadGeneration || seq !== followSeq) return;
      pack = result;
      loadErr = '';
    } catch { /* the next change or Retry reads it again */ }
  }

  async function doExport(): Promise<void> {
    if (exporting || loading || loadErr || !pack) return;
    const generation = loadGeneration;
    const id = reviewId;
    exporting = true;
    try {
      const res = await exportProofPack(id);
      if (generation !== loadGeneration) return;
      exportedMd = res.markdown;
      toasts.success('Proof Pack exported', 'A markdown snapshot was saved.');
    } catch (e) {
      if (generation === loadGeneration) toastError('Couldn’t export Proof Pack', e);
    } finally {
      if (generation === loadGeneration) exporting = false;
    }
  }

  async function copyMarkdown(): Promise<void> {
    try {
      await copyTextOrThrow(exportedMd);
      toasts.success('Copied to clipboard');
    } catch {
      toasts.warn('Couldn’t copy', 'The clipboard isn’t available here. Select the text and copy it manually.');
    }
  }

  /** A short `path:Lstart–Lend` location label. */
  function loc(f: Finding): string {
    if (!f.path) return '';
    if (f.line == null) return f.path;
    if (f.line_end != null && f.line_end !== f.line) return `${f.path}:L${f.line}–L${f.line_end}`;
    return `${f.path}:L${f.line}`;
  }

  function sortedStatus(by: Record<string, number>): [string, number][] {
    return Object.entries(by).sort((a, b) => b[1] - a[1]);
  }

  /** " · from → to" suffix for an event that carried a status transition. */
  function transitionLabel(ev: FindingEvent): string {
    if (ev.from_status && ev.to_status) return ` · ${sentenceCase(ev.from_status)} → ${sentenceCase(ev.to_status)}`;
    return '';
  }
</script>

<Modal title="Proof Pack" width={720} {onclose}>
  {#snippet children()}
    {#if loading}
      <Skeleton rows={4} height={32} />
    {:else if loadErr}
      <LoadState what="the proof pack" error={loadErr} empty onretry={() => void load(reviewId)} />
    {:else if pack}
      <!-- Summary counts -->
      <div class="pp-summary">
        <span class="pp-stat"><strong>{pack.summary.total}</strong> total</span>
        <span class="pp-stat pp-ok"><strong>{pack.summary.verified}</strong> verified</span>
        <span class="pp-stat"><strong>{pack.summary.fixed}</strong> fixed</span>
        <span class="pp-stat"><strong>{pack.summary.open}</strong> open</span>
        <span class="pp-stat"><strong>{pack.summary.with_commit}</strong> with commit</span>
        <span class="pp-stat"><strong>{pack.summary.with_test}</strong> with test</span>
      </div>
      <div class="pp-breakdown">
        {#each sortedStatus(pack.summary.by_status) as [st, n] (st)}
          <span class="chip pp-chip status-{st}">{sentenceCase(st)}: {n}</span>
        {/each}
        {#each sortedStatus(pack.summary.by_severity) as [sv, n] (sv)}
          <span class="chip pp-chip sev2-{sv}">{severityLabel(sv)}: {n}</span>
        {/each}
      </div>

      <!-- Per-finding evidence + timeline -->
      <div class="pp-list">
        {#each pack.findings as entry (entry.finding.id)}
          {@const f = entry.finding}
          <div class="pp-finding card">
            <div class="pp-finding-head">
              <span class="chip sev2-{f.severity}">{severityLabel(f.severity)}</span>
              <span class="chip status-{f.status}">{sentenceCase(f.status)}</span>
              <span class="pp-title">{f.title || f.body.split('\n')[0]}</span>
            </div>
            {#if loc(f)}<div class="pp-loc mono">{loc(f)}</div>{/if}
            {#if f.evidence}
              <pre class="pp-evidence">{f.evidence}</pre>
            {/if}
            {#if f.agent_reasoning_summary}
              <p class="pp-reason"><strong>Reasoning:</strong> {f.agent_reasoning_summary}</p>
            {/if}
            <div class="pp-artifacts">
              {#if f.linked_commit}<span class="chip pp-artifact">commit {f.linked_commit.slice(0, 9)}</span>{/if}
              {#if f.linked_test}<span class="chip pp-artifact">test {f.linked_test}</span>{/if}
              {#if f.jira_key}<span class="chip pp-artifact">{f.jira_key}</span>{/if}
            </div>
            {#if entry.events.length > 0}
              <ul class="pp-timeline">
                {#each entry.events as ev (ev.id)}
                  <li class="pp-event">
                    <span class="pp-event-kind">{sentenceCase(ev.kind)}</span>
                    <span class="pp-event-meta dim">{ev.actor}{transitionLabel(ev)}</span>
                  </li>
                {/each}
              </ul>
            {/if}
          </div>
        {/each}
        {#if pack.findings.length === 0}
          <p class="dim" style="font-size: var(--fs-s)">No findings in this review.</p>
        {/if}
      </div>

      <!-- Repo rules generated from this review -->
      {#if pack.repo_rules.length > 0}
        <h3 class="pp-section">Repo rules ({pack.repo_rules.length})</h3>
        <ul class="pp-rules">
          {#each pack.repo_rules as r (r.id)}
            <li class="pp-rule"><strong>{r.title}</strong> — {r.body}</li>
          {/each}
        </ul>
      {/if}

      <!-- Exported markdown (after Export) -->
      {#if exportedMd}
        <h3 class="pp-section">Exported snapshot</h3>
        <pre class="pp-export">{exportedMd}</pre>
      {/if}
    {/if}
  {/snippet}
  {#snippet footer()}
    {#if exportedMd}
      <button class="btn ghost" onclick={() => void copyMarkdown()}>Copy markdown</button>
    {/if}
    <button class="btn primary" disabled={exporting || loading || !!loadErr || !pack} onclick={() => void doExport()}>
      {exporting ? 'Exporting…' : 'Export'}
    </button>
    <button class="btn ghost" onclick={onclose}>Close</button>
  {/snippet}
</Modal>

<style>
  .pp-summary {
    display: flex;
    flex-wrap: wrap;
    gap: 12px;
    padding: 4px 0 10px;
    font-size: var(--fs-s);
  }
  .pp-stat strong { font-size: var(--fs-l); }
  .pp-ok { color: var(--success); }
  .pp-breakdown {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-bottom: 12px;
  }
  .pp-chip { font-size: var(--fs-xs); }
  .pp-list {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .pp-finding { padding: 10px 12px; }
  .pp-finding-head {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    margin-bottom: 4px;
  }
  .pp-title { font-size: var(--fs-s); font-weight: 600; }
  .pp-loc { font-size: var(--fs-xs); color: var(--text-dim); margin-bottom: 6px; }
  .pp-evidence {
    margin: 4px 0;
    padding: 6px 8px;
    background: var(--surface-2);
    border-radius: var(--radius-s);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    line-height: 1.45;
    white-space: pre-wrap;
    overflow-x: auto;
    max-height: 180px;
  }
  .pp-reason { margin: 4px 0; font-size: var(--fs-s); line-height: 1.5; }
  .pp-artifacts { display: flex; flex-wrap: wrap; gap: 4px; margin: 4px 0; }
  .pp-artifact {
    font-size: var(--fs-xs);
    background: color-mix(in srgb, var(--success) 16%, transparent);
    color: var(--text);
  }
  .pp-timeline { list-style: none; margin: 6px 0 0; padding: 0; }
  .pp-event { font-size: var(--fs-xs); line-height: 1.5; display: flex; gap: 6px; flex-wrap: wrap; }
  .pp-event-kind { font-weight: 600; }
  .pp-section { font-size: var(--fs-s); font-weight: 600; margin: 14px 0 6px; }
  .pp-rules { margin: 0; padding-inline-start: 18px; }
  .pp-rule { font-size: var(--fs-s); line-height: 1.5; margin-bottom: 2px; }
  .pp-export {
    margin: 0;
    padding: 8px 10px;
    background: var(--surface-2);
    border-radius: var(--radius-s);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    line-height: 1.45;
    white-space: pre-wrap;
    overflow-x: auto;
    max-height: 220px;
  }
  .dim { color: var(--text-dim); }
  .mono { font-family: var(--font-mono); }

  /* Status chips (shared vocabulary; high-contrast for verified). */
  .status-open { background: color-mix(in srgb, var(--text-dim) 16%, transparent); color: var(--text-dim); }
  .status-accepted { background: var(--accent-soft-strong); color: var(--accent-text); }
  .status-fixed { background: color-mix(in srgb, var(--warning) 18%, transparent); color: var(--warning); }
  .status-verified { background: var(--success-soft); color: var(--success); }
  .status-false_positive { background: color-mix(in srgb, var(--text-dim) 16%, transparent); color: var(--text-dim); }
  .status-waived { background: color-mix(in srgb, var(--text-dim) 16%, transparent); color: var(--text-dim); }

  /* Severity chips (red for blocker severities). */
  .sev2-critical { background: var(--danger-soft); color: var(--danger); font-weight: 600; }
  .sev2-high { background: color-mix(in srgb, var(--danger) 18%, transparent); color: var(--danger); }
  .sev2-medium { background: color-mix(in srgb, var(--warning) 18%, transparent); color: var(--warning); }
  .sev2-low { background: var(--accent-soft); color: var(--accent-text); }
  .sev2-info { background: color-mix(in srgb, var(--text-dim) 16%, transparent); color: var(--text-dim); }
</style>
