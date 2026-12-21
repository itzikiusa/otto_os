<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { generateCode, CODE_LANGS, type CodeLang } from '../../lib/api/codegen';
  import type { ApiDraft } from '../../lib/stores/apiClient.svelte';
  import { copyApiText } from './copyApiText';

  let { draft, codeLang = $bindable(), onclose }: {
    draft: ApiDraft; codeLang: CodeLang; onclose: () => void;
  } = $props();
  const codeSnippet = $derived(generateCode(draft, codeLang));
</script>

<Modal title="Generate code" width={640} onclose={onclose}>
  <div class="code-head">
    <p class="tab-help">This request as code you can paste into a script. Stored secrets appear as <code>***</code>.</p>
    <select class="input" value={codeLang} onchange={(e) => (codeLang = (e.currentTarget as HTMLSelectElement).value as CodeLang)} aria-label="Language">
      {#each CODE_LANGS as l (l.id)}<option value={l.id}>{l.label}</option>{/each}
    </select>
  </div>
  <pre class="code-snippet mono" dir="ltr">{codeSnippet}</pre>
  {#snippet footer()}
    <button class="btn" onclick={onclose}>Close</button>
    <button class="btn primary" onclick={() => void copyApiText(codeSnippet, 'code')}><Icon name="copy" size={13} />Copy code</button>
  {/snippet}
</Modal>

<style>
  .tab-help { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  .code-head { display: flex; align-items: flex-start; gap: 12px; margin-bottom: 8px; }
  .code-head .tab-help { flex: 1; }
  .code-snippet { margin: 0; max-height: 360px; overflow: auto; white-space: pre; line-height: 1.5; padding: 10px; background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-s); color: var(--text); user-select: text; }
</style>
