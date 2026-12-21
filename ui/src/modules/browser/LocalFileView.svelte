<script lang="ts">
  import { onMount } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { nativeBrowserAvailable } from '../../lib/nativeBrowser';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LocalPreviewInspector from './LocalPreviewInspector.svelte';
  import { api } from '../../lib/api/client';
  import type { FsRead } from '../../lib/api/types';
  import { frameDocument, localPath, readFileInput, type FileInput, type LocalDocument } from './localFile';
  import type { RuntimeCspViolation } from './previewAudit';

  let { input, close, navigate, openFile }: { input: FileInput; openFile: (f: File) => void; close: () => void; navigate: (address: string) => void } = $props();
  let draft = $state('');
  let source = $state(false);
  let scripts = $state(false);
  let compareSplit = $state(false);
  let revision = $state(0);
  let file = $state.raw<LocalDocument>();
  let frame = $state('');
  let error = $state('');
  let scheme = $state<'light' | 'dark' | 'auto'>('auto');
  let frameInstanceId = $state('');
  let runtimeViolations = $state.raw<RuntimeCspViolation[]>([]);
  let picker: HTMLInputElement;

  const activeSourceId = $derived(typeof input === 'string' ? input : (file?.name ?? input.name));

  function nextFrameToken(): string {
    return typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function'
      ? `csp-${crypto.getRandomValues(new Uint32Array(2)).join('-')}`
      : `csp-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
  }

  // Collect observed runtime `securitypolicyviolation` reports strictly bound
  // to the CURRENT isolated frame instance & file so stale-frame events never
  // leak across files or reloads (OT-23.21).
  $effect(() => {
    const expectedToken = frameInstanceId;
    const expectedSource = activeSourceId;
    if (!expectedToken || !scripts) return;
    const onMessage = (e: MessageEvent): void => {
      const data = e.data as { ottoPreviewCsp?: unknown; blockedUri?: unknown; effectiveDirective?: unknown } | null;
      if (!data || data.ottoPreviewCsp !== expectedToken) return;
      const blockedUri = typeof data.blockedUri === 'string' ? data.blockedUri : '';
      const effectiveDirective = typeof data.effectiveDirective === 'string' ? data.effectiveDirective : 'CSP';
      runtimeViolations = [
        ...runtimeViolations.slice(-49),
        {
          sourceId: expectedSource,
          frameInstanceId: expectedToken,
          blockedUri,
          effectiveDirective,
        },
      ];
    };
    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  });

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

  const hostFile = $derived(typeof input === 'string' && !nativeBrowserAvailable);
  function interactive(node: HTMLIFrameElement, content: string) {
    // srcdoc inherits the main document's CSP. Use the isolated preview
    // asset for trusted scripts. File bytes never enter a URL or storage.
    const key = crypto.getRandomValues(new Uint32Array(4)).join('-');
    const timeout = setTimeout(() => { error = 'Couldn’t start the interactive preview. Reload the file and try again.'; }, 12000);
    function dispose() {
      clearTimeout(timeout);
      window.removeEventListener('message', receive);
    }
    function receive(e: MessageEvent) {
      if (e.source !== node.contentWindow || e.origin !== 'null' || e.data?.previewReady !== key || !e.ports[0]) return;
      dispose();
      e.ports[0].postMessage(content);
      e.ports[0].close();
    }
    window.addEventListener('message', receive);
    const origin = location.protocol === 'tauri:' ? 'otto-preview://localhost' : '';
    node.src = `${origin}/file-preview.html#${key}`;
    return { destroy: dispose };
  }

  async function readPath(address: string, signal: AbortSignal) {
    if (!nativeBrowserAvailable) {
      const result = await api.get<FsRead>(`/fs/read?path=${encodeURIComponent(localPath(address))}`, signal);
      if (result.truncated) throw new Error('This file exceeds the 400 KiB remote preview limit. Choose a smaller file or open a copy on this device.');
      return result.content;
    }
    const { invoke } = await import('#desktop/core');
    return invoke<string>('browser_read_local_file', { address });
  }

  $effect(() => {
    const selected = input;
    void revision;
    let stale = false;
    draft = typeof selected === 'string' ? selected : selected.name;
    file = undefined;
    frame = '';
    source = false;
    scripts = false;
    compareSplit = false;
    frameInstanceId = '';
    runtimeViolations = [];
    error = '';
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
      source = !!doc.warning;
    }).catch(e => {
      if (stale) return;
      error = typeof e === 'string' ? e : e instanceof Error ? e.message : 'Couldn’t open this file.';
    });
    return () => { stale = true; request.abort(); };
  });

  async function confirmEnableScripts(): Promise<boolean> {
    const current = file;
    const ok = await confirmer.ask('Inline scripts can change this preview. Only continue if you trust the file. External resources stay disabled.', {
      title: 'Run scripts in this preview?', confirmLabel: 'Run scripts',
    });
    return ok && current === file && !!current;
  }

  async function toggleScripts() {
    if (scripts) {
      // Disabling scripts MUST also tear down the interactive split-compare pane
      // so no `allow-scripts` frame stays running (OT-23.20).
      scripts = false;
      compareSplit = false;
      frameInstanceId = '';
      runtimeViolations = [];
      return;
    }
    if (await confirmEnableScripts()) {
      frameInstanceId = nextFrameToken();
      runtimeViolations = [];
      scripts = true;
    }
  }

  async function toggleCompareSplit() {
    if (compareSplit) {
      compareSplit = false;
      return;
    }
    // Starting side-by-side comparison mounts an `allow-scripts` frame and MUST
    // require the exact same per-file confirmation as "Run scripts…" (OT-23.20).
    if (!scripts) {
      if (!(await confirmEnableScripts())) return;
      frameInstanceId = nextFrameToken();
      runtimeViolations = [];
      scripts = true;
    } else if (!frameInstanceId) {
      frameInstanceId = nextFrameToken();
      runtimeViolations = [];
    }
    compareSplit = true;
  }

  let addressInput: HTMLInputElement;
  function shortcut(e: KeyboardEvent) {
    if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey || e.defaultPrevented || !addressInput?.closest('.files')?.contains(document.activeElement)) return;
    if (e.key.toLowerCase() === 'l') { e.preventDefault(); addressInput.select(); }
    if (e.key.toLowerCase() === 'r') { e.preventDefault(); revision++; }
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    const dest = draft.trim();
    if (!dest) return;
    if (dest === (typeof input === 'string' ? input : input.name)) revision++;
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
    <button type="button" class="icon-btn" aria-label="Reload file" title="Reload file" onclick={() => revision++}><Icon name="refresh" /></button>
    <input type="file" hidden bind:this={picker} aria-label="Choose another local file" onchange={() => {
      const f = picker.files?.[0];
      picker.value = '';
      if (f) openFile(f);
    }} />
    <button type="button" class="btn small" onclick={() => picker.click()}>Open file…</button>
  </div>
  {#if error}
    <LoadState what="the local file" variant="panel" {error} empty onretry={() => revision++} />
  {:else if !file}
    <div class="blank" use:announceShown={{ text: 'Reading local file.' }}>Reading file…</div>
  {:else}
    <div class="tools tools-meta">
      <strong title={file.name} dir="auto">{file.name}</strong>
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
    {#if file.kind === 'HTML' && !source && file.text}
      <LocalPreviewInspector
        html={file.text}
        sourceId={activeSourceId}
        scriptsEnabled={scripts}
        {compareSplit}
        {runtimeViolations}
        activeFrameInstanceId={frameInstanceId}
        ontogglecompare={() => void toggleCompareSplit()}
      />
    {/if}
    {#if !file.text}
      <div class="blank" use:announceShown={{ text: 'This file is empty.' }}>This file is empty.</div>
    {:else if !source && file.kind === 'HTML' && compareSplit && scripts}
      <div class="compare-grid" data-testid="preview-compare-split">
        <div class="compare-pane">
          <div class="compare-label">Scripts disabled (sandbox="")</div>
          <iframe
            sandbox=""
            title={`${file.name} preview (scripts disabled)`}
            referrerpolicy="no-referrer"
            srcdoc={frameDocument(frame, false, false, 'light')}
          ></iframe>
        </div>
        <div class="compare-pane">
          <div class="compare-label">Sandboxed scripts (allow-scripts)</div>
          {#key `cmp:${file.name}:${revision}:${frameInstanceId}`}
            <iframe
              sandbox="allow-scripts"
              title={`${file.name} preview (sandboxed scripts)`}
              referrerpolicy="no-referrer"
              use:interactive={frameDocument(frame, true, false, 'light', frameInstanceId)}
            ></iframe>
          {/key}
        </div>
      </div>
    {:else if !source && (file.kind === 'HTML' || file.kind === 'Markdown')}
      {#key `${scripts}:${file.kind === 'Markdown' ? scheme : 'html'}:${frameInstanceId}`}
        {#if scripts}
          <iframe sandbox="allow-scripts" title={`${file.name} preview`} referrerpolicy="no-referrer" use:interactive={frameDocument(frame, true, false, 'light', frameInstanceId)}></iframe>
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
  .tools { padding: var(--sp-2); border-block-end: 1px solid var(--border); flex-wrap: wrap; }
  form, form input, .tools strong { flex: 1; min-inline-size: 0; }
  .tools-nav form { flex: 1 1 180px; }
  .tools strong { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  .tools .kind { font-size: var(--fs-s); color: var(--text-dim); white-space: nowrap; flex-shrink: 0; }
  .blank { margin: auto; padding: var(--sp-4); text-align: center; overflow-wrap: anywhere; }
  .warning { padding: var(--sp-2) var(--sp-3); font-size: var(--fs-s); color: var(--warning); background: var(--warning-soft); overflow-wrap: anywhere; }
  .source-view, iframe { flex: 1; min-block-size: 0; inline-size: 100%; margin: 0; border: 0; }
  .compare-grid { flex: 1; min-block-size: 0; display: grid; grid-template-columns: 1fr 1fr; gap: 1px; background: var(--border); }
  .compare-pane { display: flex; flex-direction: column; min-block-size: 0; background: var(--bg); }
  .compare-label { padding-block: 4px; padding-inline: 10px; font-size: var(--fs-xs); font-weight: 500; color: var(--text-dim); background: var(--surface); border-block-end: 1px solid var(--separator); }
  @media (max-width: 640px) { .compare-grid { grid-template-columns: 1fr; } }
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
