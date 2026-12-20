<script lang="ts">
  import { announceShown } from '../../../lib/announce.svelte';
  import Skeleton from '../../../lib/components/Skeleton.svelte';
  import { onMount, untrack } from 'svelte';
  import type { ScratchMockup, ScratchComment, ScratchPin } from '../../../lib/api/types';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { router } from '../../../lib/router.svelte';
  import { ide } from '../ideStore.svelte';
  import { scratches, onScratches } from '../shell/ideScratches.svelte';
  import { ideLayout } from '../shell/ideLayout.svelte';
  import { closeMockups, reviewRoute, type ReviewAddress } from './openMockup';
  import { copyReviewLink } from './reviewLink';
  import { downloadMockup, previewReady } from '../../../lib/scratches/saveMockup';
  import { html, leaf, readMember, imageFile, fontFile } from '../../../lib/scratches/mockupFiles';
  import { mediaType, type Destination } from './mockupPaths';
  import { ReviewNotes } from './reviewNotes.svelte';
  import MockupFrame from './MockupFrame.svelte';
  import MockupOutline from './MockupOutline.svelte';
  import MockupComments from './MockupComments.svelte';

  interface Props { item: ScratchMockup; address: ReviewAddress; onreload: () => void }
  let { item, address, onreload }: Props = $props();
  // The host keys this component by the physical file. Switching pages
  // preserves the outline, comment stream and keyboard focus.
  const feedback = new ReviewNotes(untrack(() => item.path));
  const archive = $derived(!html(item.path));
  const entry = $derived(address.entry || item.entry);
  const current = $derived(item.pages.indexOf(entry));
  const isPage = $derived(current !== -1);
  const label = $derived(leaf(entry || item.path));
  const fragment = $derived(address.fragment);
  let width = $state(window.innerWidth);
  const narrow = $derived(width <= 640);
  let files = $state(untrack(() => archive && !narrow));
  let notes = $state(false);
  let full = $state(false);
  let source = $state(false);
  let placing = $state(false);
  let locate = $state.raw<ScratchPin | null>(null);
  let scripts = $state(false);
  let hasScripts = $state(false);
  let missing = $state.raw<string[]>([]);
  let notice = $state('');
  let fallbackLink = $state('');
  let attempt = $state(0);
  let fault = $state('');
  let loaded = $state.raw<{ entry: string; text: string; url: string; bytes: number; draft: boolean } | null>(null);
  const content = $derived(loaded?.entry === entry ? loaded : null);
  const showFiles = $derived(archive && files && !full && !(width < 1024 && notes));
  const showNotes = $derived(notes && !placing && !full);
  const canPost = $derived(isPage && !!content && !content.draft && !fault);
  const allowSource = $derived(!imageFile(entry) && !fontFile(entry));
  let back = $state.raw<Destination[]>([]);

  onMount(() => feedback.watch());

  $effect(() => {
    void attempt;
    const file = entry;
    const ctl = new AbortController();
    let url = '';
    fault = '';
    hasScripts = false;
    missing = [];
    loaded = null;
    scripts = false;
    source = false;
    const unsaved = untrack(() => {
      if (archive || !onScratches()) return undefined;
      const edit = ide.tabs.find(t => t.path === scratches.root + '/' + item.path);
      return edit?.dirty ? edit.content : undefined;
    });
    if (!isPage && !item.assets.includes(file)) {
      fault = 'This file is missing from the ZIP. Open another page from the file list.';
      return;
    }
    void (async () => {
      const blob = unsaved === undefined ? await readMember(item.path, file, ctl.signal) : new Blob([unsaved]);
      if (ctl.signal.aborted) return;
      if (imageFile(file) || fontFile(file)) url = URL.createObjectURL(blob.slice(0, blob.size, mediaType(file)));
      const text = url ? '' : await blob.text();
      if (!ctl.signal.aborted) loaded = { entry: file, text, url, bytes: blob.size, draft: unsaved !== undefined };
    })().catch(e => { if (!ctl.signal.aborted) fault = loadErrorText(e); });
    return () => { ctl.abort(); if (url) URL.revokeObjectURL(url); };
  });

  async function mayLeave() {
    if (feedback.busy) return false;
    if (!feedback.draft.trim() && !feedback.pin) return true;
    const leave = await confirmer.ask('Your comment has not been added to this page.', {
      title: 'Discard this comment?', confirmLabel: 'Discard', cancelLabel: 'Keep writing', danger: true,
    });
    if (leave) { feedback.draft = ''; feedback.pin = null; }
    return leave;
  }

  async function visit(to: Destination, options: { jump?: ScratchComment; pop?: boolean } = {}) {
    const changing = entry !== to.entry || fragment !== to.fragment;
    if (changing && !(await mayLeave())) return;
    if (changing && !options.pop) back = [...back.slice(-49), { entry, fragment }];
    if (options.pop) back = back.slice(0, -1);
    if (narrow) { files = false; notes = false; }
    placing = false;
    source = false;
    notice = '';
    fallbackLink = '';
    locate = options.jump?.pin ?? null;
    if (changing) router.replace(reviewRoute(item.path, to.entry, to.fragment));
  }
  function open(entry: string) { void visit({ entry, fragment: '' }); }

  async function beforeClose() {
    if (placing) { placing = false; return false; }
    if (full) { full = false; return false; }
    if (narrow && (notes || files)) { notes = files = false; return false; }
    return mayLeave();
  }

  async function leave(library = false) {
    if (await mayLeave()) {
      if (library) router.replace(reviewRoute());
      else closeMockups();
    }
  }

  async function toggleScripts() {
    const page = entry;
    if (scripts || await confirmer.ask('Only enable a page you trust. Its scripts run in an isolated preview and can change what the page displays.', {
      title: 'Run scripts on ' + label + '?', confirmLabel: 'Enable scripts',
    })) {
      if (entry !== page) return;
      scripts = !scripts;
      source = false;
      fault = '';
    }
  }
  function toggleNotes() {
    notes = !notes;
    if (notes) {
      if (width < 1024) files = false;
      feedback.retry();
    }
  }
  function toggleFiles() {
    if (width < 1024 && notes) { notes = false; files = true; }
    else files = !files;
  }
  async function link() {
    try { fallbackLink = await copyReviewLink({ path: item.path, entry, fragment }); }
    catch (e) { notice = loadErrorText(e); }
  }

  function menu(el: HTMLElement) {
    const choices: MenuItem[] = [
      { label: 'Browse mockups', icon: 'gallery', action: () => void leave(true) },
      { label: 'Copy page link', icon: 'link', action: () => void link() },
      { label: 'Download original', icon: 'download', action: () => void downloadMockup(item.path) },
      { label: 'Reload from Scratches', icon: 'refresh', action: () => void mayLeave().then(ok => { if (ok) onreload(); }) },
    ];
    if (isPage && hasScripts) choices.push({ label: scripts ? 'Disable scripts' : 'Enable scripts…', icon: 'play', action: () => void toggleScripts() });
    if (!archive && onScratches()) {
      choices.push({ label: 'Open in editor', icon: 'edit', action: async () => {
        if (!(await mayLeave())) return;
        closeMockups();
        await ide.openFile(scratches.root + '/' + item.path, { preview: false });
        ideLayout.pane = 'editor';
      } });
    }
    ctxMenu.showAt(el, choices);
  }
</script>
<svelte:window bind:innerWidth={width} />

<Modal fullBleed title={'Preview ' + label} onclose={closeMockups} onbeforeclose={beforeClose} dismissable={!feedback.busy}>
  <div class="review" data-testid="mockup-review" class:full class:narrow>
    {#if full}
      <button type="button" class="icon-btn exit" aria-label="Exit full view" title="Exit full view (Esc)" onclick={() => full = false}><Icon name="minimize" size={16} /></button>
    {:else}
      <div class="tools" role="group" aria-label="Mockup controls">
        <button type="button" class="icon-btn wide" aria-label="Browse mockups" title="Browse mockups" onclick={() => void leave(true)}><Icon name="gallery" size={16} /></button>
        {#if archive}
          <button type="button" class="icon-btn" title="Browse pages and files" aria-label="Browse pages and files" aria-pressed={showFiles} onclick={toggleFiles}><Icon name="sidebar" size={16} /></button>
        {/if}
        {#if back.length}
          <button type="button" class="icon-btn" aria-label="Back in mockup" title="Back in mockup" onclick={() => void visit(back.at(-1)!, { pop: true })}><Icon name="chevronLeft" size={16} /></button>
        {/if}
        <div class="name" title={entry || item.path}><bdi>{label}</bdi>
          {#if archive && isPage}<small>{current + 1} of {item.pages.length}</small>{/if}
        </div>
        {#if allowSource}
          <div class="segmented" role="group" aria-label="Mockup display">
            {#if isPage}
              <button type="button" aria-label="Preview" title="Show preview" aria-pressed={!source} onclick={() => source = false}><Icon name="eye" size={14} /><span>Preview</span></button>
            {/if}
            <button type="button" aria-label="Source" title="Show source" aria-pressed={source || !isPage} onclick={() => source = true}><Icon name="code" size={14} /><span>Source</span></button>
          </div>
        {/if}
        {#if hasScripts && isPage}
          <button type="button" class="btn small ghost wide" aria-pressed={scripts} onclick={() => void toggleScripts()}>{scripts ? 'Scripts on' : 'Scripts off'}</button>
        {/if}
        <button type="button" class="icon-btn wide" title="Copy page link" aria-label="Copy page link" onclick={() => void link()}><Icon name="link" size={16} /></button>
        <button type="button" class="icon-btn comments" title="Comments" aria-label="Comments" aria-pressed={showNotes} onclick={toggleNotes}>
          <Icon name="comment" size={16} />{#if feedback.count}<span>{feedback.count}</span>{/if}
        </button>
        <button type="button" class="icon-btn" title="Full view" aria-label="Full view" onclick={() => full = true}><Icon name="maximize" size={16} /></button>
        <button type="button" class="icon-btn" title="More actions" aria-label="More actions" onclick={e => menu(e.currentTarget)}><Icon name="more" size={16} /></button>
        <button type="button" class="icon-btn" title="Close preview" aria-label="Close preview" onclick={() => void leave()}><Icon name="x" size={16} /></button>
      </div>
    {/if}
    {#if !full && (placing || notice || missing.length || content?.draft || fallbackLink)}
      <div class="message" use:announceShown={placing ? "Select a spot on this page" : notice || missing[0] || ""}>
        {#if placing}
          Select a spot on this page.
          <button type="button" class="btn small" onclick={() => placing = false}>Cancel</button>
        {:else if fallbackLink}
          <input dir="auto" class="input" value={fallbackLink} readonly aria-label="Page link" onfocus={e => e.currentTarget.select()} />
          <button type="button" class="btn small" onclick={() => fallbackLink = ''}>Close</button>
        {:else if notice}
          <span>{notice}</span><button type="button" class="btn small" onclick={() => notice = ''}>Dismiss</button>
        {:else if content?.draft}
          Unsaved preview. Save in the editor to review the same page on another computer.
        {:else}
          <span title={missing.join('\n')}>{missing.length} unavailable {missing.length === 1 ? 'asset' : 'assets'} · {missing[0]}</span>
          <button type="button" class="btn small" onclick={() => missing = []}>Dismiss</button>
        {/if}
      </div>
    {/if}
    <div class="workspace">
      {#if showFiles}
        <div class="drawer left">
          <MockupOutline {item} {entry} notes={feedback.notes} onopen={open} onclose={() => files = false} />
        </div>
      {/if}
      <div class="page" data-testid="mockup-page" inert={narrow && (showFiles || showNotes)}>
        {#if fault && !source}
          <EmptyState icon="warning" tone="error" title="Couldn’t show preview" body={fault} actionLabel="Retry" onaction={() => attempt++}>
            {#if entry !== item.entry}<button class="btn ghost" type="button" onclick={() => open(item.entry)}>Open start page</button>{/if}
          </EmptyState>
        {:else if !content}
          <Skeleton label={label} />
        {:else if content.url}
          {#if fontFile(entry)}
            <div class="wait">{label} · {Math.ceil(content.bytes / 1024)} KiB · Font for the HTML pages</div>
          {:else}
            <img src={content.url} alt={label} />
          {/if}
        {:else}
          {#if isPage && !fault}
            <div class="render" class:concealed={source} inert={source}>
              {#key scripts}
                <MockupFrame {item} {entry} source={content.text} {fragment} {scripts} {placing} locate={feedback.pin ?? locate}
                  onlink={dest => void visit(dest)}
                  onpin={pin => { feedback.pin = pin; placing = false; notes = true; locate = null; }}
                  onescape={() => { void beforeClose().then(ok => { if (ok) closeMockups(); }); }}
                  onready={(interactive, absent) => { previewReady(item.path); hasScripts = interactive; missing = absent; }}
                  onblocked={() => notice = 'This link is outside the mockup or the file is missing.'}
                  onerror={msg => fault = msg} />
              {/key}
            </div>
          {/if}
          {#if source || !isPage}
            <pre dir="ltr" aria-label="File source" data-testid="mockup-source"><code>{content.text}</code></pre>
          {/if}
        {/if}
      </div>
      {#if showNotes}
        <div class="drawer right">
          <MockupComments {feedback} {entry} {fragment} {canPost} canPin={canPost && !source}
            onclose={() => notes = false} onplace={() => placing = true}
            onjump={note => void visit({ entry: note.entry, fragment: note.fragment }, { jump: note })} />
        </div>
      {/if}
    </div>
  </div>
</Modal>

<style>
  .review { position: relative; display: flex; flex-direction: column; block-size: 100%; min-inline-size: 0; color: var(--text); background: var(--surface); }
  .tools, .message { display: flex; align-items: center; gap: var(--sp-3); min-block-size: 44px; padding-inline: var(--sp-4); border-block-end: 1px solid var(--border); }
  .tools > button { flex-shrink: 0; min-inline-size: 32px; block-size: 32px; }
  .tools .comments { inline-size: auto; min-inline-size: 32px; gap: var(--sp-2); font-variant-numeric: tabular-nums; }
  .tools > button[aria-pressed="true"] { background: var(--accent-soft); color: var(--accent-text); }
  .name { flex: 1; min-inline-size: 0; display: flex; align-items: baseline; gap: var(--sp-4); font-weight: 550; }
  .name bdi, .message span { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .name small { flex: none; color: var(--text-dim); font-weight: 400; font-size: var(--fs-s); }
  .segmented button { display: inline-flex; align-items: center; gap: var(--sp-2); }
  .message { background: var(--accent-soft); min-block-size: 34px; font-size: var(--fs-s); justify-content: center; }
  .message input { flex: 1; }
  .workspace { flex: 1; min-block-size: 0; min-inline-size: 0; display: flex; position: relative; }
  .page { position: relative; flex: 1; min-inline-size: 0; overflow: auto; background: var(--surface-2); }
  .render, .wait { position: absolute; inset: 0; }
  .render.concealed { visibility: hidden; pointer-events: none; z-index: -1; }
  .wait { display: grid; place-items: center; padding: var(--sp-6); color: var(--text-dim); overflow-wrap: anywhere; }
  .drawer { flex: none; min-inline-size: 0; }
  .left { inline-size: clamp(194px, 19vw, 310px); }
  .right { inline-size: clamp(290px, 26vw, 380px); }
  pre { display: block; margin: 0; padding: var(--sp-6); white-space: pre-wrap; overflow-wrap: anywhere; user-select: text; font-size: var(--fs-s); line-height: 1.6; }
  img { display: block; inline-size: 100%; block-size: 100%; object-fit: contain; }
  .exit { position: absolute; inset-block-start: max(var(--sp-4), env(safe-area-inset-top)); inset-inline-end: var(--sp-4); z-index: 2; background: var(--surface); color: var(--text); border: 1px solid var(--border); inline-size: 34px; block-size: 34px; box-shadow: var(--glass-shadow); }
  .narrow .drawer { position: absolute; inset: 0; z-index: 1; inline-size: 100%; }
  @media (max-width: 1024px) { .segmented span, .name small { display: none; } }
  @media (max-width: 640px) {
    .tools { flex-wrap: wrap; justify-content: space-between; gap: var(--sp-1); padding: var(--sp-2); }
    .tools .wide { display: none; }
    .tools > button, .segmented button { min-block-size: 38px; min-inline-size: 30px; padding-inline: var(--sp-2); }
    .message { padding-block: var(--sp-2); min-block-size: 40px; }
    .name { order: -1; flex-basis: 100%; padding-inline: var(--sp-3); font-size: var(--fs-s); min-block-size: 16px; }
    .name small { display: inline; margin-inline-start: auto; }
    .tools .comments span { display: none; }
  }
</style>
