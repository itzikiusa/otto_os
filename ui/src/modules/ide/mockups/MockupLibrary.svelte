<script lang="ts">
  import { announceShown } from '../../../lib/announce.svelte';
  import Skeleton from '../../../lib/components/Skeleton.svelte';
  import { api } from '../../../lib/api/client';
  import type { ScratchMockupIndex } from '../../../lib/api/types';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { router } from '../../../lib/router.svelte';
  import { savedMockup } from '../../../lib/scratches/saveMockup';
  import { ide } from '../ideStore.svelte';
  import { onScratches } from '../shell/ideScratches.svelte';
  import { closeMockups, reviewRoute } from './openMockup';
  import { base, html, leaf, planUpload, upload, type Upload } from '../../../lib/scratches/mockupFiles';

  let picker: HTMLInputElement = $state()!;
  let folder: HTMLInputElement = $state()!;
  let query = $state('');
  let error = $state('');
  let result = $state.raw<ScratchMockupIndex | null>(null);
  let attempt = $state(0);
  let plan = $state<Upload | null>(null);
  let fault = $state('');
  let saving = $state(false);
  let dragging = $state(false);
  const editable = $derived(auth.can('agents', 'edit'));
  const filtered = $derived(result?.files.filter(f => f.path.toLowerCase().includes(query.trim().toLowerCase())) ?? []);
  const size = (bytes: number) => bytes > 1048576 ? (bytes / 1048576).toFixed(1) + ' MiB' : Math.ceil(bytes / 1024) + ' KiB';

  $effect(() => {
    void attempt;
    const ctl = new AbortController();
    error = '';
    void api.get<ScratchMockupIndex>(base, ctl.signal).then(r => {
      if (!ctl.signal.aborted) result = r;
    }).catch(e => { if (!ctl.signal.aborted) error = loadErrorText(e); });
    return () => ctl.abort();
  });

  function choose(files: FileList | null, directory = false) {
    if (!files?.length || saving || !editable) return;
    fault = '';
    plan = null;
    try { plan = planUpload(Array.from(files), directory); }
    catch (e) { fault = loadErrorText(e); }
    picker.value = folder.value = '';
  }

  async function save(e: SubmitEvent) {
    e.preventDefault();
    if (!plan || saving) return;
    saving = true;
    fault = '';
    try {
      const saved = await upload(plan);
      if (onScratches()) void reveal(saved.path);
      savedMockup(saved.path);
      router.replace(reviewRoute(saved.path, saved.entry));
    } catch (e) {
      fault = loadErrorText(e);
    } finally { saving = false; }
  }

  async function reveal(path: string) {
    const target = ide.target;
    const file = target.root.replace(/\/+$/, '') + '/' + path;
    await ide.loadTree();
    if (ide.target !== target) return;
    const dir = file.slice(0, file.lastIndexOf('/'));
    if (ide.childrenByDir[dir]) await ide.loadTree(dir);
    if (ide.target === target) await ide.revealInProjectTree(file);
  }
</script>

<Modal title="Mockups" width={720} onclose={closeMockups} dismissable={!saving}>
  <div class="library" data-testid="mockup-library">
    <p>Open these files on any computer signed into your account on this Otto host.</p>
    {#if editable}
      <input type="file" hidden multiple bind:this={picker} data-testid="mockup-picker" onchange={() => choose(picker.files)} />
      <input type="file" hidden multiple webkitdirectory bind:this={folder} data-testid="mockup-folder" onchange={() => choose(folder.files, true)} />
      {#if plan}
        <form onsubmit={save}>
          <label for="mockup-name">Save as one file in Scratches → Mockups</label>
          <div class="review-row">
            <input dir="auto" class="input" id="mockup-name" required maxlength="215" bind:value={plan.name} disabled={saving} />
            <span class="mono">{plan.ext}</span>
          </div>
          <p>{plan.files.length} selected · {size(plan.bytes)}{plan.skipped ? ` · ${plan.skipped} hidden or unsupported files skipped` : ''}. Existing names get a number.</p>
          <div class="review-row end">
            <button class="btn" type="button" disabled={saving} onclick={() => { plan = null; fault = ''; }}>Cancel</button>
            <button class="btn primary" type="submit" disabled={saving || !plan.name.trim()}>{saving ? 'Saving…' : 'Save and preview'}</button>
          </div>
        </form>
      {:else}
        <div class="drop" class:dragging role="group" aria-label="Import mockups"
          ondragover={(e) => { e.preventDefault(); dragging = true; }}
          ondragleave={() => (dragging = false)}
          ondrop={(e) => { e.preventDefault(); dragging = false; choose(e.dataTransfer?.files ?? null); }}>
          <Icon name="archive" size={24} />
          <div><strong>Drop HTML files or a ZIP</strong><p>Several pages and their assets stay together in one ZIP.</p></div>
          <div class="review-row">
            <button type="button" class="btn primary" onclick={() => picker.click()}>Choose files</button>
            <button type="button" class="btn" onclick={() => folder.click()}>Folder…</button>
          </div>
        </div>
      {/if}
      {#if fault}<p class="error" use:announceShown={{text: fault, assertive: true}}>{fault}</p>{/if}
    {/if}
    {#if error}
      <EmptyState tone="error" title="Couldn’t load mockups" icon="warning" body={error} actionLabel="Retry" onaction={() => attempt++} />
    {:else if !result}
      <Skeleton label="mockups" />
    {:else if !result.files.length}
      <EmptyState icon="gallery" title="No mockups yet" body="HTML and ZIP files in Scratches appear here." />
    {:else}
      <div class="review-row">
        <strong>Scratches</strong>
        <input dir="auto" class="input" type="search" bind:value={query} placeholder="Find a mockup…" aria-label="Find a mockup" />
        <button type="button" class="icon-btn" title="Reload mockups" aria-label="Reload mockups" onclick={() => attempt++}><Icon name="refresh" size={14} /></button>
      </div>
      {#if result.truncated}<p>Showing up to 2,000 files. You can also preview files from the tree.</p>{/if}
      <div class="list">
        {#each filtered as file (file.path)}
          <button type="button" class="item" disabled={saving} onclick={() => router.replace(reviewRoute(file.path))} aria-label={'Preview ' + file.path}>
            <Icon name={html(file.path) ? 'code' : 'archive'} size={16} />
            <div><b dir="auto">{leaf(file.path)}</b><p>{file.path.includes('/') ? file.path.slice(0, file.path.lastIndexOf('/')) + ' · ' : ''}{size(file.size)} · {new Date(file.modified_at).toLocaleDateString()}</p></div>
            {#if result.open[file.path]}<span><Icon name="comment" size={13} /> {result.open[file.path]}</span>{/if}
            <span>Preview <Icon name="chevronRight" size={12} /></span>
          </button>
        {:else}
          <p>No matching mockups.</p>
        {/each}
      </div>
    {/if}
  </div>
</Modal>

<style>
  .library, form { display: grid; gap: var(--sp-3); grid-template-columns: minmax(0, 1fr); }
  p { margin: 0; color: var(--text-dim); font-size: var(--fs-s); overflow-wrap: anywhere; }
  .review-row, .drop, .item, .item span { display: flex; align-items: center; gap: var(--sp-2); }
  .drop, form { background: var(--surface-2); padding: var(--sp-4); border: 1px dashed var(--border); border-radius: var(--radius-m); flex-wrap: wrap; }
  .dragging { background: var(--accent-soft); border-color: var(--accent-text); }
  .drop > div:first-of-type, .item div { flex: 1; min-inline-size: 0; }
  .drop > div:first-of-type { flex-basis: 220px; }
  .end { justify-content: flex-end; }
  .error { color: var(--danger); }
  input { flex: 1; min-inline-size: 0; }
  .list { display: grid; max-block-size: 45dvh; overflow-y: auto; }
  .item { border: 0; color: var(--text); background: transparent; border-block-start: 1px solid var(--border); padding: var(--sp-3) var(--sp-2); text-align: start; overflow-wrap: anywhere; }
  .item:hover { background: var(--hover); }
  .item span { color: var(--accent-text); font-size: var(--fs-s); gap: var(--sp-1); }
  @media (max-width: 640px) {
    .library button { min-block-size: 40px; }
    .drop { padding: var(--sp-3); }
    .drop .review-row { inline-size: 100%; }
    .drop button { flex: 1; }
  }
</style>
