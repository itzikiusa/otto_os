<script lang="ts">
  // The run page's Summary, Artefacts and Changes tabs (loaded on first open,
  // its own chunk). Summary: each job's check-run annotations as a Problems
  // list, failures first — a row opens that job's log, its file:line opens on
  // GitHub at the run's commit. Artefacts: download through the same save path
  // as Jenkins artefacts (~/Downloads on the desktop app). Changes: the
  // commits since the workflow's previous run on the branch. Kept scroll.
  import { onDestroy, untrack } from 'svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { openExternal } from '../../../lib/external';
  import { loadErrorText } from '../../../lib/loadError';
  import { toastError } from '../../../lib/toastError';
  import { plural } from '../../../lib/plural';
  import { api } from '../../../lib/api/client';
  import { ghaApi } from '../../../lib/api/gha';
  import type { GhaAnnotations, GhaArtifact, GhaArtifacts, GhaChanges, GhaJob, GhaRun } from '../../../lib/api/types';
  import { formatBytes, streamArtifactDownload } from '../jenkins/artifactDownload';
  import { keepScroll } from '../argocd/keepScroll';
  import CiArtifactProvenanceCard from '../CiArtifactProvenanceCard.svelte';
  import { resolveGhaArtifactProvenanceMap, type ArtifactProvenance } from '../ciAnalysisModel';
  import { provenanceLedger } from '../provenanceLedger.svelte';
  import { ghaStatus } from './ghaModel';
  import type { GhaTab } from './ghaViewState';

  interface Props {
    tab: GhaTab;
    connection: string;
    run: GhaRun;
    attempt: number;
    jobs: GhaJob[];
    scroll: number;
    onscroll: (top: number) => void;
    /** Show a job's log. */
    onjob: (id: number) => void;
  }
  let { tab, connection, run, attempt, jobs, scroll, onscroll, onjob }: Props = $props();

  let data = $state.raw<GhaAnnotations | GhaArtifacts | GhaChanges | null>(null);
  let serverProvenance = $state.raw<readonly ArtifactProvenance[] | null>(null);
  let error = $state('');
  let loading = $state(true);
  // Read on open, again when the run, attempt or tab changes (and when a running run ends).
  const ended = $derived(run.status === 'completed');
  const key = $derived(`${tab}|${run.repo}|${run.id}|${attempt}|${ended}`);
  let rev = 0;
  async function load(): Promise<void> {
    const r = ++rev;
    loading = true;
    error = '';
    serverProvenance = null;
    try {
      if (tab === 'artefacts') {
        const qs = new URLSearchParams({
          repo: run.repo,
          run_id: String(run.id),
          attempt: String(attempt),
        }).toString();
        const [artsRes, provRes] = await Promise.all([
          ghaApi.artifacts(connection, run.repo, run.id),
          api
            .get<{ artifacts: ArtifactProvenance[] }>(
              `/gha/connections/${encodeURIComponent(connection)}/run/provenance?${qs}`,
            )
            .catch(() => null),
        ]);
        if (r === rev) {
          data = artsRes;
          serverProvenance = provRes?.artifacts ?? null;
        }
      } else {
        const next = tab === 'summary' ? await ghaApi.annotations(connection, run.repo, run.id, attempt) : await ghaApi.changes(connection, run.repo, run.id);
        if (r === rev) data = next;
      }
    } catch (e) {
      if (r === rev) error = loadErrorText(e);
    } finally {
      if (r === rev) loading = false;
    }
  }
  $effect(() => {
    void key;
    // Untracked: the run object is new on every poll, and only `key` may read again.
    untrack(() => {
      data = null;
      void load();
    });
  });

  const notes = $derived(data && 'annotations' in data ? data : null);
  const arts = $derived(data && 'artifacts' in data ? data : null);
  const changes = $derived(data && 'commits' in data ? data : null);
  const artifactProvenance = $derived.by(() => {
    if (!arts) return new Map<number, ArtifactProvenance>();
    return resolveGhaArtifactProvenanceMap(connection, run, jobs, arts.artifacts, serverProvenance);
  });
  $effect(() => {
    const list = [...artifactProvenance.values()];
    if (list.length > 0) untrack(() => provenanceLedger.record(list));
  });
  let openProv = $state<number | null>(null);
  const fileUrl = (path: string, line: number) => `https://github.com/${run.repo}/blob/${run.head_sha}/${path}#L${line}`;
  const LEVEL = { failure: { icon: 'x', tone: 'danger', word: 'Error' }, warning: { icon: 'warning', tone: 'warning', word: 'Warning' }, notice: { icon: 'info', tone: 'info', word: 'Notice' } } as const;
  const failedJobs = $derived(jobs.filter((j) => ghaStatus(j).key === 'failed'));

  let busy = $state.raw<Record<number, number>>({});
  const activeDownloads = new Set<AbortController>();
  let destroyed = false;

  function cleanupReads(): void {
    destroyed = true;
    rev++;
    for (const ac of activeDownloads) ac.abort();
    activeDownloads.clear();
  }
  onDestroy(cleanupReads);

  async function download(a: GhaArtifact): Promise<void> {
    const ac = new AbortController();
    activeDownloads.add(ac);
    busy = { ...busy, [a.id]: 0 };
    try {
      await streamArtifactDownload(ghaApi.artifactPath(connection, run.repo, a.id), `${a.name}.zip`, ac.signal, (p) => {
        if (!destroyed && !ac.signal.aborted) busy = { ...busy, [a.id]: p.loaded };
      });
    } catch (e) {
      if (!destroyed && !ac.signal.aborted) toastError(`Couldn’t download ${a.name}`, e);
    } finally {
      activeDownloads.delete(ac);
      if (!destroyed) {
        const { [a.id]: _, ...rest } = busy;
        busy = rest;
      }
    }
  }
</script>

<div class="scroll" use:keepScroll={{ top: scroll, ready: !!data, onscroll }} data-testid="gha-{tab}">
  {#if error}
    <div class="part"><LoadState variant="compact" what="this tab" {error} onretry={() => void load()} empty /></div>
  {:else if loading && !data}
    <div class="part"><LoadState variant="compact" what="this tab" loading empty rows={3} /></div>
  {:else if notes}
    {#if notes.annotations.length === 0}
      <p class="none">{failedJobs.length ? `No annotations. ${plural(failedJobs.length, 'job')} failed: open ${failedJobs.length > 1 ? 'one' : 'it'} in the graph to read its log.` : 'No errors, warnings or notices in this run.'}</p>
    {:else}
      <ul class="list" aria-label="Problems">
        {#each notes.annotations as a, i (i)}
          {@const l = LEVEL[a.level]}
          <li class="problem">
            <button type="button" class="open" onclick={() => onjob(a.job_id)} title="Show the log of {a.job_name}" data-testid="gha-annotation">
              <span class="lv tone-{l.tone}"><Icon name={l.icon} size={12} /><span class="sr">{l.word}</span></span>
              <span class="txt">
                {#if a.title}<strong dir="auto">{a.title}</strong>{/if}
                <span class="msg" dir="auto">{a.message}</span>
                <span class="where">{a.job_name}</span>
              </span>
            </button>
            {#if a.path && a.path !== '.github'}
              <button type="button" class="btn link small mono" onclick={() => void openExternal(fileUrl(a.path, a.start_line))} title="Open {a.path}:{a.start_line} on GitHub at this run’s commit">{a.path}:{a.start_line}</button>
            {/if}
          </li>
        {/each}
      </ul>
      {#if notes.truncated}<p class="none">GitHub returns at most 50 annotations per job; the rest are on GitHub.</p>{/if}
    {/if}
  {:else if arts}
    {#if arts.artifacts.length === 0}
      <p class="none">This run uploaded no artefacts.</p>
    {:else}
      <ul class="list">
        {#each arts.artifacts as a (a.id)}
          {@const prov = artifactProvenance.get(a.id)}
          {@const chain = prov ? provenanceLedger.trace(prov) : null}
          {@const showProv = openProv === a.id || chain?.integrity_status === 'substituted'}
          <li class="gr-art">
            <div class="gr-row">
              <Icon name="archive" size={14} />
              <span class="grow mono" dir="ltr">{a.name}</span>
              {#if a.digest}<span class="meta mono" title={a.digest}>{a.digest.slice(0, 15)}…</span>{/if}
              <span class="meta">{formatBytes(a.size_in_bytes)}</span>
              {#if prov}
                <button
                  type="button"
                  class="btn small ghost"
                  aria-expanded={showProv}
                  onclick={() => (openProv = openProv === a.id ? null : a.id)}
                  data-testid="gha-artifact-provenance-btn"
                >
                  {showProv ? 'Hide provenance' : 'Provenance'}
                </button>
              {/if}
              {#if a.expired}
                <span class="meta">Expired</span>
              {:else if busy[a.id] !== undefined}
                <span class="meta">{busy[a.id] ? formatBytes(busy[a.id]) : 'Downloading…'}</span>
              {:else}
                <button type="button" class="btn small" onclick={() => void download(a)}><Icon name="download" size={12} /> Download</button>
              {/if}
            </div>
            {#if showProv && chain}
              <CiArtifactProvenanceCard {chain} />
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
  {:else if changes}
    {#if changes.commits.length === 0}
      <p class="none">No changes since the previous run.</p>
    {:else}
      <ul class="list">
        {#each changes.commits as c (c.sha)}
          <li class="gr-row">
            <button type="button" class="btn link small mono sha" onclick={() => void copyWithToast(c.sha, 'commit SHA')} title="Copy commit SHA {c.sha}">{c.sha.slice(0, 8)}</button>
            <span class="grow" dir="auto">{c.message.split('\n')[0]}</span>
            {#if c.author}<span class="meta">{c.author}</span>{/if}
            <button type="button" class="icon-btn" onclick={() => void openExternal(c.html_url)} aria-label="Open the commit on GitHub" title="Open on GitHub"><Icon name="external" size={12} /></button>
          </li>
        {/each}
      </ul>
      {#if changes.truncated && changes.compare_url}
        <p class="none">The first 50 commits. <button type="button" class="btn link small" onclick={() => void openExternal(changes.compare_url!)}>Compare on GitHub</button></p>
      {/if}
    {/if}
  {/if}
</div>

<style>
  .scroll {
    flex: 1;
    min-block-size: 0;
    overflow: auto;
  }
  .part {
    padding: 4px 16px;
  }
  .none {
    margin: 0;
    padding: 8px 16px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .list {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .gr-art {
    border-block-end: 1px solid var(--separator);
  }
  .gr-art .gr-row {
    border-block-end: 0;
  }
  .gr-row,
  .problem {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 16px;
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-s);
    min-inline-size: 0;
  }
  .problem {
    align-items: flex-start;
    flex-wrap: wrap;
  }
  .open {
    display: flex;
    gap: 8px;
    flex: 1;
    min-inline-size: 0;
    padding: 4px 0;
    border: 0;
    background: none;
    color: var(--text);
    text-align: start;
    cursor: pointer;
    font-size: var(--fs-s);
  }
  .txt {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-inline-size: 0;
  }
  .msg {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .where,
  .meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .lv {
    display: inline-flex;
    padding-block-start: 2px;
  }
  .lv.tone-danger {
    color: var(--danger);
  }
  .lv.tone-warning {
    color: var(--warning);
  }
  .lv.tone-info {
    color: var(--info);
  }
  .sr {
    position: absolute;
    inline-size: 1px;
    block-size: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
  .grow {
    flex: 1;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sha {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
  @media (pointer: coarse) {
    .gr-row :global(.btn),
    .gr-row :global(.icon-btn),
    .open {
      min-block-size: 44px;
    }
  }
</style>
