<script lang="ts">
  // The one question before a script that is new to this computer: what it is,
  // where it runs, and all of its text.
  import { langEditor, langLabel } from '../../../lib/api/scriptLangs';
  import LazyCodeEditor from '../../../lib/components/LazyCodeEditor.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import type { ScriptQuestion } from '../../../lib/stores/apiClient/savedAccess.svelte';

  let { question }: { question: ScriptQuestion } = $props();
  const step = $derived(question.step);
</script>

<Modal title="Run this script?" width={640} onclose={() => question.answer(false)}>
  <p>{#if step.name === null}This {langLabel(step.lang)} script of the request{:else}The {langLabel(step.lang)} script of the preset “<bdi>{step.name}</bdi>”{/if} is new to this computer. It runs as a program here, without network and without your files. Read it before you let it run.</p>
  <div class="editor"><LazyCodeEditor tokens lsp={false} path="script.{langEditor(step.lang) || 'txt'}" content={step.code} root="" language={langEditor(step.lang)} readOnly /></div>
  <p class="dim">Otto remembers your answer for exactly this text and asks again when it changes.</p>
  {#snippet footer()}
    <button type="button" class="btn" onclick={() => question.answer(false)}>Don’t run</button>
    <button type="button" class="btn primary" onclick={() => question.answer(true)}>Run script</button>
  {/snippet}
</Modal>

<style>
  p { margin: 0; font-size: var(--fs-m); line-height: 1.5; overflow-wrap: anywhere; }
  .editor { block-size: 260px; margin-block: 12px; border: 1px solid var(--border); border-radius: var(--radius-s); overflow: hidden; }
  .dim { font-size: var(--fs-s); color: var(--text-dim); }
</style>
