<script lang="ts">
  // The files a step wrote (ux.md §4.4): the run's context files named
  // `step{N}-…`, read in place; "All run files" widens to every file of the
  // run (folders open in place). A binary file (its read has no text) offers
  // Download.
  import { onDestroy } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { authedBlobUrl } from '../../../lib/api/client';
  import { browseRunContext, readRunContext } from '../../../lib/api/workflows';
  import { copyWithToast } from '../../../lib/clipboard';
  import { downloadBlobUrl } from '../../../lib/downloadBlob';
  import { loadErrorText } from '../../../lib/loadError';
  import { formatBytes } from '../../../lib/metric-format';
  import { toastError } from '../../../lib/toastError';
  import type { FsEntry, FsRead } from '../../../lib/api/types';

  const entrySize = (f: FsEntry): number | null => {
    const sz = (f as FsEntry & { size?: unknown; size_bytes?: unknown }).size ?? (f as FsEntry & { size_bytes?: unknown }).size_bytes;
    return typeof sz === 'number' && Number.isFinite(sz) ? sz : null;
  };

  interface Props {
    runId: string;
    contextDir: string | null | undefined;
    /** `step3-checkout-pr-branch`; null lists every top-level file. */
    stepFile: string | null;
    /** The step's detail version: a change (it is running) re-reads the list. */
    version?: string | number | null;
  }
  let { runId, contextDir, stepFile, version = null }: Props = $props();

  let all = $state(false);
  /** The folder "All run files" shows ('' = the run's root). */
  let dir = $state('');
  let files = $state.raw<FsEntry[] | null>(null);
  let error = $state<string | null>(null);
  let open = $state<{ path: string; read: FsRead | null; error: string | null } | null>(null);
  let reload = $state(0);

  // Another step's files: its open preview and folder go with it.
  // Depend on derived primitives, not prop getters backed by re-created objects.
  const currentRunId = $derived(runId);
  const currentStepFile = $derived(stepFile);
  $effect(() => {
    void currentRunId;
    void currentStepFile;
    open = null;
    all = false;
    dir = '';
  });
  // A new folder/step/Retry lists at once (loading state); a running step's
  // version change re-reads in place, at most every 2 s, keeping the list shown.
  let listedKey = '';
  let listedAt = 0;
  let listAc: AbortController | null = null;
  onDestroy(() => listAc?.abort());
  $effect(() => {
    const id = currentRunId;
    const prefix = all ? null : currentStepFile;
    const path = all ? dir : '';
    const key = `${id}\0${prefix}\0${path}\0${reload}`;
    void version;
    const fresh = key !== listedKey;
    listedKey = key;
    if (fresh) {
      listAc?.abort();
      files = null;
      error = null;
    }
    const t = setTimeout(() => {
      listedAt = Date.now();
      const ac = (listAc = new AbortController());
      browseRunContext(id, path, ac.signal).then(
        (b) => {
          if (listedKey === key) files = b.entries.filter((e) => (prefix ? !e.is_dir && e.name.startsWith(prefix) : !e.name.startsWith('.')));
        },
        (e) => {
          if (!ac.signal.aborted && listedKey === key && files === null) error = loadErrorText(e);
        },
      );
    }, fresh ? 0 : Math.max(0, listedAt + 2000 - Date.now()));
    return () => clearTimeout(t);
  });

  let showAc: AbortController | null = null;
  onDestroy(() => showAc?.abort());
  const previewBytes = $derived(open?.read?.content ? new TextEncoder().encode(open.read.content).length : 0);

  async function show(path: string): Promise<void> {
    showAc?.abort();
    const ac = new AbortController();
    showAc = ac;
    const rid = runId;
    open = { path, read: null, error: null };
    try {
      const read = await readRunContext(rid, path, ac.signal);
      if (!ac.signal.aborted && runId === rid && open?.path === path) open.read = read;
    } catch (e) {
      if (!ac.signal.aborted && runId === rid && open?.path === path) open.error = loadErrorText(e);
    }
  }

  async function download(path: string): Promise<void> {
    try {
      const url = await authedBlobUrl(`/workflow-runs/${encodeURIComponent(runId)}/context/read?path=${encodeURIComponent(path)}&download=1`);
      downloadBlobUrl(url, path.split('/').pop() ?? 'file');
    } catch (e) {
      toastError('Couldn’t download the file', e);
    }
  }
</script>

{#if all && dir}
  <button type="button" class="btn small back" onclick={() => (dir = dir.split('/').slice(0, -1).join('/'))}><Icon name="chevronLeft" size={12} />{dir.split('/').slice(0, -1).join('/') || 'All run files'}</button>
{/if}
<LoadState what="the files" loading={files === null && !error} {error} empty={!files?.length} onretry={() => reload++}>
  {#snippet emptyView()}<p class="none">{all ? 'This folder is empty.' : stepFile ? 'This step wrote no files.' : 'This run has no files.'}</p>{/snippet}
  <ul class="files">
    {#each files ?? [] as f (f.path)}
      {@const sz = !f.is_dir ? entrySize(f) : null}
      <li>
        <button type="button" class="file" class:on={open?.path === f.path} onclick={() => (f.is_dir ? (dir = f.path) : show(f.path))}>
          <Icon name={f.is_dir ? 'folder' : 'file'} size={13} />
          <span class="ellipsis fname" dir="auto">{f.name}</span>
          {#if sz != null}<span class="fsize">{formatBytes(sz)}</span>{/if}
        </button>
      </li>
    {/each}
  </ul>
</LoadState>
{#if open}
  {@const path = open.path}
  <div class="preview">
    <div class="prev-head">
      <span class="prev-path ellipsis" dir="ltr" title={path}>{path}</span>
      {#if open.read?.content}
        <span class="fsize">{formatBytes(previewBytes)}</span>
        <button type="button" class="btn small" onclick={() => void copyWithToast(open!.read!.content, 'File preview')}>
          <Icon name="copy" size={12} />Copy preview
        </button>
      {/if}
      <button type="button" class="btn small" onclick={() => void download(path)}>
        <Icon name="download" size={12} />Download full file
      </button>
      <button type="button" class="icon-btn" aria-label="Close preview" title="Close preview" onclick={() => (open = null)}>
        <Icon name="x" size={12} />
      </button>
    </div>
    <LoadState what="the file" variant="compact" loading={!open.read && !open.error} error={open.error} empty={!open.read} onretry={() => void show(path)}>
      {#if open.read?.content}
        <pre class="content" dir="auto">{open.read.content}</pre>
        {#if open.read.truncated}<p class="none">Showing the first 400 KB. Download the full file for the rest.</p>{/if}
      {:else if open.read}
        <p class="none">This file has no text preview.</p>
      {/if}
    </LoadState>
  </div>
{/if}
{#if stepFile && contextDir}
  <button type="button" class="btn small" aria-pressed={all} onclick={() => ((all = !all), (dir = ''))}>{all ? 'This step’s files' : 'All run files'}</button>
{/if}

<style>
  .files {
    margin: 0;
    margin-block-end: var(--sp-4);
    padding: 0;
    list-style: none;
  }
  .file {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    inline-size: 100%;
    min-block-size: 32px;
    padding-inline: var(--sp-4);
    border: 0;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
  }
  .file:hover {
    background: var(--hover);
  }
  .file.on {
    background: var(--accent-soft);
  }
  .fname {
    flex: 1;
    min-inline-size: 0;
  }
  .fsize {
    flex: none;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .preview {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    margin-block-end: var(--sp-4);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    padding: var(--sp-3);
  }
  .prev-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
    padding-block-end: var(--sp-2);
    border-block-end: 1px solid var(--border);
  }
  .prev-path {
    flex: 1;
    min-inline-size: 120px;
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .content {
    margin: 0;
    padding: var(--sp-3);
    max-block-size: 480px;
    overflow: auto;
    border-radius: var(--radius-s);
    background: var(--surface);
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .none {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    margin: 0;
    padding-block: var(--sp-4);
    font-size: var(--fs-m);
    color: var(--text-dim);
  }
  .back {
    margin-block-end: var(--sp-4);
  }
  @media (pointer: coarse) {
    .file {
      min-block-size: 44px;
    }
  }
</style>
