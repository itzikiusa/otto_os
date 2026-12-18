<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import Modal from '../../lib/components/Modal.svelte';

  import { harnessLabel } from '../../lib/providers';
  import { inferredProviderFamily, previewProvider, type ProviderDef } from './providerForm';

  const BUILTIN_NAMES = new Set(['claude', 'codex', 'agy', 'gemini', 'grok', 'opencode', 'pi', 'muse', 'shell']);

  interface Props {
    previous?: ProviderDef;
    editing: string | null;
    name: string;
    cmd: string;
    args: string;
    resumeArgs: string;
    updateCmd: string;
    modelArgs: string;
    modelFamily: string;
    asAccount: boolean;
    formError: string;
    saving: boolean;
    onclose: () => void;
    onsave: () => void;
  }

  let {
    editing,
    previous,
    name = $bindable(),
    cmd = $bindable(),
    args = $bindable(),
    resumeArgs = $bindable(),
    updateCmd = $bindable(),
    modelArgs = $bindable(),
    modelFamily = $bindable(),
    asAccount = $bindable(false),
    formError,
    saving,
    onclose,
    onsave,
  }: Props = $props();
  let sampleModel = $state('sample-model');
  let sampleCwd = $state('/Users/example/My Project');
  const preview = $derived(previewProvider({ cmd, args, resumeArgs, updateCmd, modelArgs, modelFamily }, name, sampleCwd, sampleModel, previous));
  const resolvedFamily = $derived(inferredProviderFamily({ cmd, modelFamily }, name));
  const canGroupAsAccount = $derived(
    !!resolvedFamily &&
    !BUILTIN_NAMES.has(name.trim().toLowerCase()) &&
    name.trim().toLowerCase() !== resolvedFamily,
  );
</script>

<Modal title={editing ? `Edit ${editing}` : 'New provider'} width={560} {onclose}>
  <form
    class="grid"
    id="provider-form"
    onsubmit={(e) => {
      e.preventDefault();
      onsave();
    }}
  >
    <div class="field">
      <label for="pv-name">Name</label>
      <input dir="ltr" id="pv-name" class="input mono-in" bind:value={name} placeholder="kilo" spellcheck="false" autocomplete="off" />
    </div>
    <div class="field">
      <label for="pv-cmd">Command</label>
      <input dir="ltr" id="pv-cmd" class="input mono-in" bind:value={cmd} placeholder="kilo" spellcheck="false" autocomplete="off" />
    </div>
    {#if canGroupAsAccount && resolvedFamily}
      <label class="as-account">
        <input type="checkbox" bind:checked={asAccount} data-testid="provider-as-account" />
        <span>
          <strong>Show as an account under {harnessLabel(resolvedFamily)}</strong>
          <span class="hint">Folds into {harnessLabel(resolvedFamily)}’s account menu in Threads instead of listing as a separate top-level provider.</span>
        </span>
      </label>
    {/if}
    <details class="templates">
      <summary>Arguments and optional templates</summary>
      <div class="grid">
        <div class="field">
          <label for="pv-args">Arguments</label>
          <input dir="ltr" id="pv-args" class="input mono-in" bind:value={args} placeholder={'--session {sid}'} spellcheck="false" />
        </div>
        <div class="field">
          <label for="pv-resume">Resume arguments</label>
          <input dir="ltr" id="pv-resume" class="input mono-in" bind:value={resumeArgs} placeholder={'--resume {sid}'} spellcheck="false" />
        </div>
        <div class="field">
          <label for="pv-update">Update command</label>
          <input dir="ltr" id="pv-update" class="input mono-in" bind:value={updateCmd} placeholder={'npm i -g @kilocode/cli'} spellcheck="false" />
        </div>
        <div class="field">
          <label for="pv-model">Model flag template</label>
          <input dir="ltr" id="pv-model" class="input mono-in" bind:value={modelArgs} placeholder={'--model {model}'} spellcheck="false" />
        </div>
        <div class="field">
          <label for="pv-family">CLI family</label>
          <select id="pv-family" class="input" bind:value={modelFamily}>
            <option value="">Auto-detect from name or command</option>
            <option value="claude">Claude Code</option>
            <option value="codex">Codex</option>
            <option value="agy">Antigravity</option>
            <option value="gemini">Gemini CLI</option>
            <option value="grok">Grok</option>
            <option value="opencode">OpenCode</option>
            <option value="pi">Pi</option>
            <option value="muse">Muse</option>
          </select>
        </div>
      </div>
      <p class="hint">Use <code>{'{sid}'}</code> for the session ID, <code>{'{cwd}'}</code> for the folder and <code>{'{model}'}</code> in model flags. Quote arguments containing spaces.</p>
    </details>
    {#if preview.launch.length}
      <fieldset class="preview">
        <legend>Launch preview</legend>
        <div class="grid">
          <div class="field"><label for="example-cwd">Sample workspace</label><input class="input mono-in" dir="ltr" id="example-cwd" bind:value={sampleCwd} /></div>
          <div class="field"><label for="example-model">Sample model</label><input class="input mono-in" dir="ltr" id="example-model" bind:value={sampleModel} /></div>
        </div>
        <p class="hint">Each quoted value is one argument. Sample values stay here. No command runs.</p>
        <div class="argv" dir="ltr" data-testid="provider-launch">{#each preview.launch as arg}<code>{JSON.stringify(arg)}</code>{/each}</div>
        {#if preview.resume}
          <p class="hint">Resume</p>
          <div class="argv" dir="ltr">{#each preview.resume as arg}<code>{JSON.stringify(arg)}</code>{/each}</div>
        {/if}
      </fieldset>
    {/if}
  </form>
  {#if formError}<p class="field-err" use:announceShown={{ text: formError, assertive: true }}>{formError}</p>{/if}
  {#snippet footer()}
    <button class="btn" onclick={onclose}>Cancel</button>
    <button class="btn primary" type="submit" form="provider-form" disabled={saving}>
      {saving ? 'Saving…' : editing ? 'Save provider' : 'Add provider'}
    </button>
  {/snippet}
</Modal>

<style>
  .templates, .preview, .as-account { grid-column: 1 / -1; min-width: 0; }
  .as-account {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    margin-block: var(--sp-2);
    padding: var(--sp-2) var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    cursor: pointer;
    font-size: var(--fs-s);
  }
  .as-account input { margin-top: 2px; flex-shrink: 0; }
  .as-account > span { display: grid; gap: 2px; min-width: 0; }
  .preview { margin: 0; padding: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius-s); }
  .argv { display: flex; flex-wrap: wrap; gap: var(--sp-1); margin-block: var(--sp-2); }
  .argv code { white-space: pre-wrap; overflow-wrap: anywhere; min-width: 0; }
  summary { cursor: pointer; padding-block: var(--sp-2); font-size: var(--fs-s); }
  .grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 0 12px;
  }
  .mono-in {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .hint {
    margin: 0;
    max-width: 78ch;
    font-size: var(--fs-xs);
    line-height: 1.5;
    color: var(--text-dim);
  }
  .field-err {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--danger);
  }
  code {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    background: var(--surface-2);
    padding: 1px 4px;
    border-radius: var(--radius-s);
  }
  @media (max-width: 640px) {
    .templates, .preview, .as-account { grid-column: 1 / -1; min-width: 0; }
  .as-account {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    margin-block: var(--sp-2);
    padding: var(--sp-2) var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    cursor: pointer;
    font-size: var(--fs-s);
  }
  .as-account input { margin-top: 2px; flex-shrink: 0; }
  .as-account > span { display: grid; gap: 2px; min-width: 0; }
  .preview { margin: 0; padding: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius-s); }
  .argv { display: flex; flex-wrap: wrap; gap: var(--sp-1); margin-block: var(--sp-2); }
  .argv code { white-space: pre-wrap; overflow-wrap: anywhere; min-width: 0; }
  summary { cursor: pointer; padding-block: var(--sp-2); font-size: var(--fs-s); }
  .grid {
      grid-template-columns: 1fr;
    }
  }
</style>
