<script lang="ts">
  // The connection's environment presets (DESIGN §9 "Linking"): saved once,
  // reused by every linked job — the deploy repository, where the version is
  // read, and each environment's branch, path and Argo CD application
  // templates ({name} = a job's deploy name, {project} = its project).
  import Modal from '../../../../lib/components/Modal.svelte';
  import Notice from '../../../../lib/components/Notice.svelte';
  import { confirmer } from '../../../../lib/confirm.svelte';
  import { loadErrorText } from '../../../../lib/loadError';
  import { toasts } from '../../../../lib/toast.svelte';
  import { viewport } from '../../../../lib/stores/viewport.svelte';
  import type { JenkinsEnvPresetSet } from '../../../../lib/api/types';
  import EnvRowsEditor from './EnvRowsEditor.svelte';
  import { envApi, envStore } from './envStore.svelte';

  interface Props {
    controller: string;
    onclose: () => void;
  }
  let { controller, onclose }: Props = $props();

  // svelte-ignore state_referenced_locally
  const saved = envStore.configs[controller]?.presets ?? null;
  const blank: JenkinsEnvPresetSet = { name: '', deploy_repo: '', version_file: 'values.yml', version_key: '', presets: [] };
  let draft = $state<JenkinsEnvPresetSet>(structuredClone($state.snapshot(saved) ?? blank));
  draft.presets = draft.presets.map((p) => ({ path: '', argocd_app: '', ...p }));
  // svelte-ignore state_referenced_locally
  const start = JSON.stringify(draft);
  const dirty = $derived(JSON.stringify(draft) !== start);
  let busy = $state(false);
  let error = $state('');

  async function save(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    busy = true;
    error = '';
    try {
      const out = await envApi.savePresets(controller, {
        ...draft,
        presets: draft.presets.map((p) => ({ name: p.name, branch: p.branch, path: p.path || undefined, argocd_app: p.argocd_app || undefined })),
      });
      await envStore.loadConfig(controller, true);
      envStore.forget(controller);
      toasts.success('Environment presets saved', `${out.presets.length} environments on ${out.deploy_repo}`);
      onclose();
    } catch (err) {
      error = loadErrorText(err);
    } finally {
      busy = false;
    }
  }
  async function remove(): Promise<void> {
    const ok = await confirmer.ask('Linked jobs that use the presets keep their link but show no environments until presets are saved again or the job lists its own.', {
      title: 'Remove the environment presets?',
      confirmLabel: 'Remove',
      danger: true,
    });
    if (!ok) return;
    busy = true;
    try {
      await envApi.removePresets(controller);
      await envStore.loadConfig(controller, true);
      envStore.forget(controller);
      onclose();
    } catch (err) {
      error = loadErrorText(err);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="Environment presets" width={820} {onclose} {dirty} bottom={viewport.isPhone}>
  <form id="jk-env-presets" class="form" class:phone={viewport.isPhone} onsubmit={save}>
    <p class="hint">Saved once on this connection and reused by every job you link; a job only gives its deploy name and project.</p>
    <div class="grid">
      <div class="field">
        <label for="jk-ep-name">Name</label>
        <input id="jk-ep-name" class="input" dir="auto" placeholder="Platform" disabled={busy} bind:value={draft.name} />
      </div>
      <div class="field wide">
        <label for="jk-ep-repo">Deploy repository</label>
        <input id="jk-ep-repo" class="input mono" dir="ltr" placeholder="git@example.com:acme/deploy.git" required disabled={busy} bind:value={draft.deploy_repo} spellcheck="false" />
      </div>
      <div class="field">
        <label for="jk-ep-file">Version file</label>
        <input id="jk-ep-file" class="input mono" dir="ltr" required disabled={busy} bind:value={draft.version_file} spellcheck="false" />
      </div>
      <div class="field">
        <label for="jk-ep-key">Version key</label>
        <input id="jk-ep-key" class="input mono" dir="ltr" placeholder="app.service.version" disabled={busy} bind:value={draft.version_key} spellcheck="false" />
        <span class="hint">Dotted; empty = the commit subject.</span>
      </div>
    </div>
    <h5>Environments</h5>
    <p class="hint">
      Branch and path take {'{name}'} and {'{project}'}. A path is the folder (or file) inside the repository; empty = its root. Keep the branch constant
      (e.g. main) when environments are folders on one branch.
    </p>
    <EnvRowsEditor bind:rows={draft.presets} disabled={busy} />
    {#if error}<Notice tone="danger">{error}</Notice>{/if}
  </form>
  {#snippet footer()}
    {#if saved}<button type="button" class="btn danger-text" disabled={busy} onclick={remove}>Remove presets…</button>{/if}
    <span class="spacer"></span>
    <button type="button" class="btn" disabled={busy} onclick={onclose}>Cancel</button>
    <button type="submit" form="jk-env-presets" class="btn primary" disabled={busy || !dirty}>{busy ? 'Saving…' : 'Save'}</button>
  {/snippet}
</Modal>

<style>
  /* Phone: fields and buttons take a finger (44 px). */
  .form.phone :global(:is(.input, .btn)),
  .form.phone .linkish {
    min-block-size: 44px;
  }
  .form {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 200px), 1fr));
    gap: 8px 12px;
  }
  .wide {
    grid-column: span 2;
  }
  h5 {
    margin: 8px 0 0;
    font-size: var(--fs-s);
  }
  .hint {
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .danger-text {
    color: var(--danger);
  }
  .spacer {
    flex: 1;
  }
  @media (max-width: 640px) {
    .wide {
      grid-column: auto;
    }
  }
</style>
