<script lang="ts">
  // The Scripts tab: what runs before sending and after the response. Presets
  // run first, in their order, then the request's own script.
  import Icon from '../../../lib/components/Icon.svelte';
  import type { ScriptLang } from '../../../lib/api/types';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import { scriptPlace } from '../../../lib/stores/apiClient/typedScripts';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import SavedLinks from './SavedLinks.svelte';
  import ScriptEditor from './ScriptEditor.svelte';
  import { HINTS } from './scriptExamples';
  import { addMenu, exampleMenu, saveScript } from './savedActions';

  const draft = $derived(apiClient.draft);
  const canEdit = $derived(apiClient.home.canEdit);
  function set(slot: 'pre' | 'post', code: string): void {
    apiClient.draft = slot === 'pre' ? { ...apiClient.draft, pre_request_script: code } : { ...apiClient.draft, post_response_script: code };
  }
  function setLang(slot: 'pre' | 'post', lang: ScriptLang | undefined): void {
    apiClient.draft = slot === 'pre' ? { ...apiClient.draft, pre_lang: lang } : { ...apiClient.draft, post_lang: lang };
  }
</script>

{#snippet block(slot: 'pre' | 'post', title: string, code: string, lang: ScriptLang | undefined)}
  <div class="script-block" role="group" aria-label={title}>
    <div class="script-head">
      <span class="sub-label">{title}</span>
      <span class="script-hint mono" dir="ltr">{HINTS[lang ?? 'js']?.[slot] ?? ''}</span>
    </div>
    {#if draft.saved?.[slot]}<div class="presets"><SavedLinks {slot} /></div>{/if}
    {#key draft.tabId}<ScriptEditor place={scriptPlace(draft.tabId, slot)} label="Language: {title}" file={slot} {code} {lang} root={ws.current?.root_path ?? ''} onchange={(v) => set(slot, v)} onlang={(l) => setLang(slot, l)} />{/key}
    <div class="tools">
      <button type="button" class="btn small ghost" aria-haspopup="menu" onclick={(e) => exampleMenu(e.currentTarget, slot)}>Insert example<Icon name="chevronDown" size={12} /></button>
      <button type="button" class="btn small ghost" aria-haspopup="menu" onclick={(e) => void addMenu(e.currentTarget, slot)}>Use a preset<Icon name="chevronDown" size={12} /></button>
      {#if canEdit && code.trim()}<button type="button" class="btn small ghost" onclick={() => void saveScript(slot)}>Save as preset…</button>{/if}
    </div>
  </div>
{/snippet}

<div class="scripts-pane">
  <p class="help">Optional scripts with a Postman-style <code>pm</code> object, saved with the request. JavaScript runs in a sandboxed worker for up to 5 seconds. The other languages run as a program on this computer for up to 10 seconds, with their standard library and without network or your files.</p>
  {@render block('pre', 'Before sending', draft.pre_request_script ?? '', draft.pre_lang)}
  {@render block('post', 'After the response (tests)', draft.post_response_script ?? '', draft.post_lang)}
</div>

<style>
  .scripts-pane { display: flex; flex-direction: column; gap: 12px; }
  .help { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  code { font-family: var(--font-mono); font-size: var(--fs-s); color: var(--text); }
  .script-head { display: flex; flex-wrap: wrap; align-items: baseline; gap: 0 10px; margin-block-end: 4px; min-inline-size: 0; }
  .sub-label { font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .script-hint { font-size: var(--fs-xs); color: var(--text-dim); overflow-wrap: anywhere; }
  .presets { margin-block-end: 6px; }
  .tools { display: flex; flex-wrap: wrap; gap: 4px; margin-block-start: 4px; }
  @media (max-width: 640px), (pointer: coarse) { .tools button { min-block-size: 44px; } }
</style>
