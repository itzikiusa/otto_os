<script lang="ts">
  import { onMount } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { nativeBrowserAvailable } from '../../lib/nativeBrowser';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { api } from '../../lib/api/client';
  import { oneLine } from '../../lib/webAddress';
  import { isolatedPage } from '../../lib/render/isolatedPage';
  import type { FsRead } from '../../lib/api/types';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { nativeBrowser } from '../../lib/nativeBrowser';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import LocalPage from './LocalPage.svelte';
  import { nativePages } from './native/pages.svelte';
  import { nextZoom } from './native/siteMemory';
  import { frameDocument, isPagePath, localName, localPath, readFileInput, type FileInput, type LocalDocument } from './localFile';

  let { id, input, close, navigate, openFile }: { id: string; input: FileInput; openFile: (f: FileInput, beside?: boolean) => void; close: () => void; navigate: (address: string) => void } = $props();
  const pageActive = usePageActive();
  let draft = $state('');
  let source = $state(false);
  let scripts = $state(false);
  let revision = $state(0);
  let file = $state.raw<LocalDocument>();
  let frame = $state('');
  let error = $state('');
  let scheme = $state<'light' | 'dark' | 'auto'>('auto');
  let picker: HTMLInputElement;

  function readScheme(): 'light' | 'dark' | 'auto' {
    const attr = document.documentElement.dataset.scheme;
    return attr === 'dark' || attr === 'light' ? attr : 'auto';
  }

  onMount(() => {
    scheme = readScheme();
    const obs = new MutationObserver(() => { scheme = readScheme(); });
    obs.observe(document.documentElement, { attributes: true, attributeFilter: ['data-scheme'] });
    return () => obs.disconnect();
  });

  // An HTML file by its path is a page: it runs (LocalPage). Its text is read
  // only for Source. A file picked on this device has no path to load from and
  // keeps the preview, which runs scripts only after a question.
  const pagePath = $derived(isPagePath(input) ? input : null);
  const asPage = $derived(!!pagePath && !source);
  const page = $derived(nativePages.get(id));
  let pageView = $state<ReturnType<typeof LocalPage> | null>(null);
  const shownName = $derived.by(() => {
    if (typeof input !== 'string') return input.name;
    try { return oneLine(localName(input)); } catch { return oneLine(input); }
  });
  function reload(): void {
    if (asPage && nativeBrowserAvailable) void nativePages.reload(id);
    else revision++;
  }
  function pageMenu(e: MouseEvent): void {
    const zoom = page?.zoom ?? 1;
    const down = !page || !!page.problem;
    ctxMenu.show(e, [
      { label: 'Find in page…', icon: 'search', hint: '⌘F', disabled: down, action: () => pageView?.openFind() },
      { label: 'Zoom', icon: 'maximize', hint: `${Math.round(zoom * 100)}%`, disabled: down, children: [
        { label: 'Zoom in', hint: '⌘+', action: () => void nativePages.zoom(id, nextZoom(zoom, 1)) },
        { label: 'Zoom out', hint: '⌘−', action: () => void nativePages.zoom(id, nextZoom(zoom, -1)) },
        { label: 'Actual size', hint: '⌘0', disabled: zoom === 1, action: () => void nativePages.zoom(id, 1) },
      ] },
      { label: 'Print…', icon: 'file', hint: '⌘P', disabled: down, action: () => void nativePages.act(id, 'print') },
      { label: 'Save as PDF…', icon: 'download', disabled: down, action: () => void nativePages.act(id, 'pdf', null, 'Couldn’t save the PDF') },
      { label: 'Developer tools', icon: 'bug', action: () => void nativeBrowser.devtools(id) },
    ]);
  }

  const hostFile = $derived(typeof input === 'string' && !nativeBrowserAvailable);
  const notStarted = () => { error = 'Couldn’t start the interactive preview. Reload the file and try again.'; };

  async function readPath(address: string, signal: AbortSignal) {
    if (!nativeBrowserAvailable) {
      const result = await api.get<FsRead>(`/fs/read?path=${encodeURIComponent(localPath(address))}`, signal);
      if (result.truncated) throw new Error('This file exceeds the 400 KiB remote preview limit. Choose a smaller file or open a copy on this device.');
      return result.content;
    }
    const { invoke } = await import('#desktop/core');
    return invoke<string>('browser_read_local_file', { address });
  }

  $effect.pre(() => { void input; source = false; });
  $effect(() => {
    const selected = input;
    void revision;
    let stale = false;
    draft = typeof selected === 'string' ? selected : selected.name;
    file = undefined;
    frame = '';
    scripts = false;
    error = '';
    if (pagePath) { if (!source) return; } else source = false;
    const request = new AbortController();
    void readFileInput(selected, address => readPath(address, request.signal)).then(async doc => {
      if (stale) return;
      if (doc.kind === 'Markdown') {
        const { marked } = await import('marked');
        const rendered = await marked.parse(doc.text);
        if (stale) return;
        frame = rendered;
      } else if (doc.kind === 'HTML') frame = doc.text;
      file = doc;
      if (!isPagePath(selected)) source = !!doc.warning;
    }).catch(e => {
      if (stale) return;
      error = typeof e === 'string' ? e : e instanceof Error ? e.message : 'Couldn’t open this file.';
    });
    return () => { stale = true; request.abort(); };
  });

  async function toggleScripts() {
    if (scripts) { scripts = false; return; }
    const current = file;
    const ok = await confirmer.ask('Inline scripts can change this preview. Only continue if you trust the file. External resources stay disabled.', {
      title: 'Run scripts in this preview?', confirmLabel: 'Run scripts',
    });
    if (ok && current === file && current) scripts = true;
  }

  let addressInput: HTMLInputElement;
  function shortcut(e: KeyboardEvent) {
    if (!pageActive() || !(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey || e.defaultPrevented || !addressInput?.closest('.files')?.contains(document.activeElement)) return;
    if (e.key.toLowerCase() === 'l') { e.preventDefault(); addressInput.select(); }
    if (e.key.toLowerCase() === 'r') { e.preventDefault(); reload(); }
    if (e.key.toLowerCase() === 'p' && asPage && nativeBrowserAvailable) { e.preventDefault(); void nativePages.act(id, 'print'); }
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    const dest = draft.trim();
    if (!dest) return;
    if (dest === (typeof input === 'string' ? input : input.name)) reload();
    else navigate(dest);
  }
</script>

<svelte:window onkeydown={shortcut} />
<div class="files" id="browser-tabpanel" role="region" aria-label="Local file">
  <div class="tools tools-nav">
    <button type="button" class="icon-btn" aria-label="Back to browser" title="Back to browser" onclick={close}><Icon name="chevronLeft" /></button>
    <form onsubmit={submit}>
      <input class="input" dir="ltr" bind:this={addressInput} bind:value={draft} aria-label="Address" spellcheck="false" />
      <button class="icon-btn" title="Go" aria-label="Go" type="submit"><Icon name="chevronRight" /></button>
    </form>
    <button type="button" class="icon-btn" aria-label="Reload file" title="Reload file" onclick={reload}><Icon name="refresh" /></button>
    <input type="file" hidden bind:this={picker} aria-label="Choose another local file" onchange={() => {
      const f = picker.files?.[0];
      picker.value = '';
      if (f) openFile(f);
    }} />
    <button type="button" class="btn small" onclick={() => picker.click()}>Open file…</button>
  </div>
  {#if asPage && pagePath}
    <div class="tools tools-meta">
      <strong title={oneLine(pagePath)} dir="auto">{page?.title || shownName}</strong>
      <span class="kind">HTML · {nativeBrowserAvailable ? 'This Mac' : 'Connected Mac'}</span>
      <button type="button" class="btn small" aria-pressed={false} onclick={() => { source = true; }}>Source</button>
      {#if nativeBrowserAvailable}
        <button type="button" class="icon-btn" aria-label="Page tools" title="Page tools" aria-haspopup="menu" onclick={pageMenu}><Icon name="more" size={14} /></button>
      {/if}
    </div>
    <!-- One component per file: nothing of the last page may stand over this one. -->
    {#key `${id} ${pagePath}`}
      <LocalPage bind:this={pageView} {id} path={pagePath} name={shownName} {revision} openFile={(path) => openFile(path, true)} onclosed={close} onaddress={() => addressInput?.select()} />
    {/key}
  {:else if error}
    {#if pagePath}<div class="tools tools-meta"><strong dir="auto">{shownName}</strong><button type="button" class="btn small" aria-pressed="true" onclick={() => { source = false; }}>Preview</button></div>{/if}
    <LoadState what="the local file" variant="panel" {error} empty onretry={() => revision++} />
  {:else if !file}
    <div class="blank" use:announceShown={{ text: 'Reading local file.' }}>Reading file…</div>
  {:else}
    <div class="tools tools-meta">
      <strong title={oneLine(file.name)} dir="auto">{oneLine(file.name)}</strong>
      <span class="kind">{file.kind} · {hostFile ? 'Connected Mac' : 'Local'}</span>
      {#if file.kind === 'HTML' && !source}
        <button type="button" class="btn small" onclick={toggleScripts}>{scripts ? 'Disable scripts' : 'Run scripts…'}</button>
      {/if}
      {#if file.kind !== 'Text' && !file.warning}
        <button type="button" class="btn small" aria-pressed={source} onclick={() => source = !source}>
          {source ? (file.kind === 'JSON' ? 'Format' : 'Preview') : 'Source'}
        </button>
      {/if}
    </div>
    {#if file.warning}<div class="warning" use:announceShown={{ text: file.warning }}>{file.warning}</div>{/if}
    {#if !file.text}
      <div class="blank" use:announceShown={{ text: 'This file is empty.' }}>This file is empty.</div>
    {:else if !source && (file.kind === 'HTML' || file.kind === 'Markdown')}
      {#key `${scripts}:${file.kind === 'Markdown' ? scheme : 'html'}`}
        {#if scripts}
          <iframe sandbox="allow-scripts" title={`${file.name} preview`} referrerpolicy="no-referrer" use:isolatedPage={{ page: frameDocument(frame, true, false), onfail: notStarted }}></iframe>
        {:else}
        <iframe
          class:markdown={file.kind === 'Markdown'}
          sandbox=""
          title={`${file.name} preview`}
          referrerpolicy="no-referrer"
          srcdoc={frameDocument(frame, scripts, file.kind === 'Markdown', file.kind === 'Markdown' ? scheme : 'light')}
        ></iframe>
        {/if}
      {/key}
    {:else}
      <div class="source-view" role="textbox" aria-readonly="true" aria-multiline="true" tabindex="0" aria-label={`${file.name} ${source ? 'source' : 'contents'}`}>
        <pre dir="ltr">{source ? file.text : file.formatted ?? file.text}</pre>
      </div>
    {/if}
  {/if}
</div>

<style>
  .files { display: flex; flex: 1; flex-direction: column; min-block-size: 0; min-inline-size: 0; overflow: hidden; }
  .tools, form { display: flex; align-items: center; gap: var(--sp-1); min-inline-size: 0; }
  .tools { padding: var(--sp-2) var(--sp-4); border-block-end: 1px solid var(--border); flex-wrap: wrap; }
  form, form input, .tools strong { flex: 1; min-inline-size: 0; }
  .tools-nav form { flex: 1 1 180px; }
  .tools-meta { gap: var(--sp-3); }
  .tools strong { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  .tools .kind { font-size: var(--fs-s); color: var(--text-dim); white-space: nowrap; flex-shrink: 0; }
  .blank { margin: auto; padding: var(--sp-4); text-align: center; overflow-wrap: anywhere; }
  .warning { padding: var(--sp-2) var(--sp-3); font-size: var(--fs-s); color: var(--warning); background: var(--warning-soft); overflow-wrap: anywhere; }
  .source-view, iframe { flex: 1; min-block-size: 0; inline-size: 100%; margin: 0; border: 0; }
  .source-view { box-sizing: border-box; overflow: auto; max-inline-size: 100%; }
  .source-view:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  pre { box-sizing: border-box; margin: 0; padding: var(--sp-4); font-size: var(--fs-m); white-space: pre-wrap; overflow-wrap: anywhere; user-select: text; max-inline-size: 100%; }
  iframe { background: Canvas; color-scheme: light; }
  iframe.markdown { color-scheme: inherit; }
  :global([data-scheme="dark"]) iframe.markdown { color-scheme: dark; }
  :global([data-scheme="light"]) iframe.markdown { color-scheme: light; }
  @media (max-width: 640px) {
    .tools { gap: var(--sp-2); padding: var(--sp-2); }
    .tools :global(.icon-btn), .tools :global(.btn) { min-block-size: 36px; min-inline-size: 36px; }
    .tools-meta strong { flex: 1 1 140px; }
    pre { padding: var(--sp-3); font-size: var(--fs-s); }
  }
</style>
