<script lang="ts" module>
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const CodeDialog = lazyComponent(() => import('./CodeDialog.svelte'));
  const CookieJar = lazyComponent(() => import('./CookieJarDialog.svelte'));
</script>

<script lang="ts">
  // Where the open request is saved, Save (⌘S) and its ⋯, with the dialogs they
  // open. The page shows them at the end of the tab strip, beside the tab that
  // names the request; the docked panel keeps them in its name row.
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import SaveRequestDialog from './SaveRequestDialog.svelte';
  import ImportDialog, { preloadImport } from './LazyImport.svelte';
  import { messageConnections } from './message/messageConnections.svelte';
  import { buildMoveToMenuItems, copyTabCurl, moveSavedRequest, outsideOttoNote, renameOpenRequest } from './requestActions';
  import PresetHost from './saved/PresetHost.svelte';
  import { variableMenu } from './variableActions';
  import { shortValue } from './variableText';
  import { savedAccess } from '../../lib/stores/apiClient/savedAccess.svelte';
  import { ownsRequestKey } from './requestKeys';
  import { copyApiText } from './copyApiText';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import type { CodeLang } from '../../lib/api/codegen';
  import { collectionPaths, requestVarNames, resolveVarForSend, varNames } from '../../lib/api/apiVars';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';

  interface Props {
    /** The docked panel: it has its own name field, so ⋯ needs no Rename. */
    compact?: boolean;
  }
  let { compact = false }: Props = $props();

  const draft = $derived(apiClient.draft);
  const canEdit = $derived(apiClient.home.canEdit);
  let rootEl = $state<HTMLDivElement>();
  let moreEl = $state<HTMLButtonElement>();

  // ── save ───────────────────────────────────────────────────────────────────
  let saveOpen = $state(false);
  const requestId = $derived(draft.requestId);
  const saved = $derived(requestId ? apiClient.requests.find((r) => r.id === requestId) : undefined);
  const paths = $derived(collectionPaths(apiClient.collections));
  const location = $derived.by(() => {
    if (!saved) return null;
    return saved.collection_id ? (paths.find((p) => p.id === saved.collection_id)?.path ?? 'Collection') : 'Ungrouped';
  });
  // The page's tab carries the unsaved dot; the panel has no tabs, so it says so here.
  const edited = $derived(compact && !!saved && apiClient.isDirty(draft));

  /** ⌘S: a saved request saves in place; a new one asks for a name and a place. */
  async function save(): Promise<void> {
    if (!canEdit) {
      toasts.error('Read-only', 'You have viewer access, so you can’t save requests.');
      return;
    }
    if (saved) {
      await apiClient.saveDraft(draft.name?.trim() || saved.name, saved.collection_id ?? null);
      return;
    }
    saveOpen = true;
  }
  function onDocKeydown(e: KeyboardEvent): void {
    if (!ownsRequestKey(e, 's', rootEl, compact)) return;
    e.preventDefault();
    void save();
  }
  function saveAsCopy(): void {
    apiClient.duplicateDraft();
    saveOpen = true;
  }
  async function deleteSaved(): Promise<void> {
    const target = saved;
    if (!target) return;
    if (!(await confirmer.ask(`Delete the saved request “${target.name}”? Its stored credentials are removed from the Keychain. This tab stays open as an unsaved copy.`, { title: 'Delete request' }))) return;
    if (saved?.id === target.id) await apiClient.deleteRequest(target.id);
  }

  // ── ⋯ ──────────────────────────────────────────────────────────────────────
  let codeOpen = $state(false);
  let codeLang = $state<CodeLang>('curl');
  let importOpen = $state(false);
  let cookiesOpen = $state(false);

  function moveItems(): MenuItem[] {
    const target = saved;
    return target ? buildMoveToMenuItems(target.collection_id ?? null, (colId) => void moveSavedRequest(target.id, colId)) : [];
  }
  // What a message's variables are is known by the module its editor loads.
  let messages = $state.raw<typeof import('../../lib/api/messageModel') | null>(null);
  $effect(() => {
    if (draft.kind === 'message' && !messages) void import('../../lib/api/messageModel').then((m) => (messages = m)).catch(() => {});
  });
  /** Every variable the request uses, each opening its own menu under the ⋯. */
  function variableItems(): MenuItem[] {
    const env = apiClient.activeEnv, vars = apiClient.runtimeVars, inBody = varNames(draft.body);
    const used = draft.kind === 'message'
      ? (draft.message && messages?.messageVars(draft.message, inBody, vars, env)) || []
      : requestVarNames(draft, inBody).map((name) => resolveVarForSend(name, vars, env));
    return used.map((v) => {
      return { label: v.name, hint: shortValue(v), title: v.detail, action: () => ctxMenu.showAt(moreEl, variableMenu(v, env, canEdit), { align: 'end' }) };
    });
  }
  function moreMenu(e: MouseEvent): void {
    const variables = variableItems(), isMessage = draft.kind === 'message';
    if (!isMessage) { CodeDialog.prefetch(); CookieJar.prefetch(); preloadImport(); }
    const items: MenuItem[] = [
      ...(compact ? [] : [{ label: 'Rename…', icon: 'edit', action: () => void renameOpenRequest(draft.tabId) }]),
      { label: 'Duplicate  ⌘D', icon: 'copy', action: () => apiClient.duplicateDraft() },
      ...(saved && canEdit ? [
        { label: 'Save as a copy…', icon: 'plus', action: saveAsCopy },
        { label: 'Move to…', icon: 'folder', children: moveItems() },
      ] : []),
      { separator: true },
      ...(isMessage ? [
        { label: 'Message connections…', icon: 'plug', action: () => messageConnections.open(draft.message?.target.kind) },
      ] : [
        { label: 'Copy as curl', icon: 'terminal', action: () => void (draft.saved ? copyTabCurl(draft) : copyApiText(apiClient.toCurl(), 'as curl', outsideOttoNote(draft))) },
        { label: 'Generate code…', icon: 'function', action: () => (codeOpen = true) },
        { label: 'Import from curl…', icon: 'download', action: () => (importOpen = true) },
      ]),
      { separator: true },
      ...(variables.length ? [{ label: 'Variables used', icon: 'eye', children: variables }] : []),
      { label: 'Session variables…', icon: 'key', action: () => (varsOpen = true) },
      { label: 'Presets…', icon: 'layers', action: () => savedAccess.open(isMessage ? 'headers' : 'auth') },
      ...(isMessage ? [] : [{ label: 'Cookie jar…', icon: 'archive', action: () => { cookiesOpen = true; } }]),
    ];
    if (saved && canEdit) items.push({ separator: true }, { label: 'Delete request…', icon: 'trash', danger: true, action: () => void deleteSaved() });
    ctxMenu.show(e, items);
  }

  // ── session variables (in-memory) ──────────────────────────────────────────
  let varsOpen = $state(false);
  const varEntries = $derived(Object.entries(apiClient.runtimeVars));
  let newVarKey = $state('');
  let newVarVal = $state('');
  function addVar(): void {
    if (!newVarKey.trim()) return;
    if (Object.hasOwn(apiClient.runtimeVars, newVarKey.trim())) { toasts.error('Variable name already in use'); return; }
    apiClient.setRuntimeVar(newVarKey.trim(), newVarVal);
    newVarKey = newVarVal = '';
  }
</script>

<svelte:window onkeydown={onDocKeydown} />

<div class="req-end" class:compact bind:this={rootEl}>
  {#if saved && canEdit && location}
    <button type="button" class="where where-btn" aria-haspopup="menu" title="{location} — click to move to another collection" onclick={(e) => ctxMenu.show(e, moveItems())}>
      <span class="trunc">{location}</span>
    </button>
  {:else}
    <span class="where" title={location ?? 'Not saved yet'}><span class="trunc">{location ?? 'Not saved'}</span></span>
  {/if}
  {#if edited}<span class="edited">· Edited</span>{/if}
  <span class="grow"></span>
  <button class="btn small ghost" onclick={() => void save()} title={canEdit ? 'Save request (⌘S)' : 'Viewers can’t save requests'} disabled={!canEdit}>Save</button>
  <button class="icon-btn" bind:this={moreEl} onclick={moreMenu} aria-haspopup="menu" aria-label="More request actions" title="More request actions"><Icon name="more" size={14} /></button>
</div>

{#if saveOpen}
  <SaveRequestDialog
    initialName={draft.name?.trim() || apiClient.tabLabel({ ...draft, name: '' })}
    initialCollection={saved?.collection_id ?? draft.collectionHint ?? null}
    onclose={() => (saveOpen = false)}
    onsave={async (name, collectionId) => !!(await apiClient.saveDraft(name, collectionId))}
  />
{/if}

{#if importOpen}
  <ImportDialog initial="curl" onclose={() => (importOpen = false)} />
{/if}

{#if codeOpen}
  <LazyMount lazy={CodeDialog} what="the code generator" quiet onerror={() => (codeOpen = false)}
    props={{ draft, lang: codeLang, onlang: (l: CodeLang) => (codeLang = l), onclose: () => (codeOpen = false) }} />
{/if}

{#if cookiesOpen}
  <LazyMount lazy={CookieJar} what="the cookie jar" quiet onerror={() => (cookiesOpen = false)} props={{ onclose: () => (cookiesOpen = false) }} />
{/if}

<PresetHost />

{#if varsOpen}
  <Modal title="Session variables" width={560} onclose={() => (varsOpen = false)}>
    <p class="dialog-help">Temporary values for this session only. They override the environment’s values of the same name and are cleared when Otto restarts. Scripts set them with <code>pm.environment.set()</code>.</p>
    <div class="var-list">
      {#each varEntries as [k, v] (k)}
        <div class="var-row">
          <input dir="ltr" class="input var-key mono" aria-label="Variable name" value={k} onchange={(e) => { e.currentTarget.value = apiClient.renameRuntimeVar(k, e.currentTarget.value); }} />
          <input dir="ltr" class="input var-val mono" aria-label="Value of {k}" value={v} oninput={(e) => apiClient.setRuntimeVar(k, (e.currentTarget as HTMLInputElement).value)} />
          <button class="icon-btn" title="Remove variable" aria-label="Remove variable" onclick={() => apiClient.removeRuntimeVar(k)}><Icon name="x" size={12} /></button>
        </div>
      {/each}
      <div class="var-row">
        <input dir="ltr" class="input var-key mono" placeholder="base_url" aria-label="New variable name" bind:value={newVarKey} onkeydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) addVar(); }} />
        <input dir="ltr" class="input var-val mono" placeholder="https://api.example.com" aria-label="New variable value" bind:value={newVarVal} onkeydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) addVar(); }} />
        <button class="icon-btn" title="Add variable" aria-label="Add variable" onclick={addVar}><Icon name="plus" size={12} /></button>
      </div>
    </div>
    {#snippet footer()}
      <button class="btn primary" onclick={() => (varsOpen = false)}>Done</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .req-end { display: flex; align-items: center; gap: 4px; min-width: 0; }
  .req-end.compact { flex: 1; }
  .req-end:not(.compact) .grow { display: none; }
  .where { display: inline-flex; align-items: center; min-width: 0; max-inline-size: 220px; padding: 2px 6px; font-size: var(--fs-s); color: var(--text-dim); white-space: nowrap; }
  .where-btn { border: 0; border-radius: var(--radius-s); background: transparent; cursor: pointer; font-family: inherit; }
  .where-btn:hover { color: var(--text); background: var(--hover); }
  .where-btn:focus-visible { outline: none; box-shadow: 0 0 0 2px var(--accent-soft-strong); }
  .trunc { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .edited { flex: none; font-size: var(--fs-s); color: var(--warning); }
  .dialog-help { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  code { font-family: var(--font-mono); font-size: var(--fs-s); color: var(--text); }
  .var-list { display: flex; flex-direction: column; gap: 4px; margin-block-start: 8px; }
  .var-row { display: flex; align-items: center; gap: 6px; }
  .var-key { flex: 0 1 38%; min-width: 0; font-size: var(--fs-s); }
  .var-val { flex: 1; min-width: 0; font-size: var(--fs-s); }
  @container api-main (max-width: 640px) {
    .req-end:not(.compact) .grow { display: block; }
    .where { max-inline-size: 60%; }
  }
  @media (max-width: 640px), (pointer: coarse) {
    .req-end:not(.compact) button { min-block-size: 44px; }
    .req-end:not(.compact) :global(.icon-btn) { min-inline-size: 44px; }
  }
</style>
