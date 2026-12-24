<script lang="ts">
  // The request as code to paste into a script. The language is the builder's,
  // so it stays chosen when the dialog opens again.
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { CODE_LANGS, generateCode, type CodeLang } from '../../lib/api/codegen';
  import type { ApiDraft } from '../../lib/stores/apiClient.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { savedAccess } from '../../lib/stores/apiClient/savedAccess.svelte';
  import { copyApiText } from './copyApiText';
  import { outsideOttoNote } from './requestActions';

  interface Props {
    draft: ApiDraft;
    lang: CodeLang;
    onlang: (lang: CodeLang) => void;
    onclose: () => void;
  }
  let { draft, lang, onlang, onclose }: Props = $props();

  /** The request with its presets; null while they are read. */
  let whole = $state.raw<ApiDraft | null>(null);
  let problem = $state('');
  $effect(() => {
    const asked = draft;
    whole = asked.saved ? null : asked;
    problem = '';
    if (asked.saved) savedAccess.whole(asked).then(
      (got) => { if (asked === draft) whole = got?.draft ?? asked; },
      (e) => { if (asked === draft) problem = loadErrorText(e); },
    );
  });
  const snippet = $derived(whole ? generateCode(whole, lang) : '');
</script>

<Modal title="Generate code" width={640} {onclose}>
  <div class="code-head">
    <p>This request as code you can paste into a script. Stored secrets appear as <code>***</code>. {outsideOttoNote(draft) ?? ''}</p>
    <select class="input" value={lang} onchange={(e) => onlang((e.currentTarget as HTMLSelectElement).value as CodeLang)} aria-label="Language">
      {#each CODE_LANGS as l (l.id)}<option value={l.id}>{l.label}</option>{/each}
    </select>
  </div>
  {#if problem}<p class="problem" use:announceShown={{ text: problem, assertive: true }}>{problem}</p>
  {:else}<pre class="code-snippet mono" dir="ltr">{snippet || 'Reading the presets…'}</pre>{/if}
  {#snippet footer()}
    <button class="btn" onclick={onclose}>Close</button>
    <button class="btn primary" disabled={!snippet} onclick={() => void copyApiText(snippet, 'code')}><Icon name="copy" size={13} />Copy code</button>
  {/snippet}
</Modal>

<style>
  .code-head { display: flex; align-items: flex-start; gap: 12px; margin-bottom: 8px; }
  p { flex: 1; margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  .problem { color: var(--danger); }
  code { font-family: var(--font-mono); font-size: var(--fs-s); color: var(--text); }
  .code-snippet { margin: 0; max-height: 360px; overflow: auto; white-space: pre; line-height: 1.5; padding: 10px; background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-s); color: var(--text); user-select: text; }
</style>
