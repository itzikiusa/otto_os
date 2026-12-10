<script lang="ts">
  // "Linked repositories" for one job (DESIGN §9 "Linking", mockup 8 ②): its
  // deploy name ({name}) and project ({project}) fill the connection's
  // environment presets; every field can still be changed for this job — its
  // own environment list (skip one, type a branch or path by hand), the
  // deploy repository, the version file and key — and the optional source
  // repository (+ its folder in a monorepo) with the releases filter.
  // Nothing is linked until Save. Opened from the Environments tab, or for a
  // job with no link yet from the console's job menu (see report).
  import Modal from '../../../../lib/components/Modal.svelte';
  import Notice from '../../../../lib/components/Notice.svelte';
  import { confirmer } from '../../../../lib/confirm.svelte';
  import { loadErrorText } from '../../../../lib/loadError';
  import { lazyComponent } from '../../../../lib/lazy-component.svelte';
  import { toasts } from '../../../../lib/toast.svelte';
  import { viewport } from '../../../../lib/stores/viewport.svelte';
  import type { JenkinsEnvPreset, JenkinsJobLink } from '../../../../lib/api/types';
  import EnvRowsEditor from './EnvRowsEditor.svelte';
  import { envApi, envStore } from './envStore.svelte';

  interface Props {
    controller: string;
    job: string;
    onclose: () => void;
  }
  let { controller, job, onclose }: Props = $props();

  const PresetsEditor = lazyComponent(() => import('./PresetsEditor.svelte'));
  let presetsOpen = $state(false);

  // svelte-ignore state_referenced_locally
  void envStore.loadConfig(controller);
  const cfg = $derived(envStore.configs[controller]);
  const presets = $derived(cfg?.presets ?? null);
  // svelte-ignore state_referenced_locally
  const saved = envStore.configs[controller]?.links[job] ?? null;
  const row = (p: JenkinsEnvPreset): JenkinsEnvPreset => ({ name: p.name, branch: p.branch, path: p.path ?? '', argocd_app: p.argocd_app ?? '' });
  // svelte-ignore state_referenced_locally
  let link = $state({
    deploy_name: saved?.deploy_name ?? job.split('/').pop() ?? '',
    project: saved?.project ?? '',
    source_repo: saved?.source_repo ?? '',
    source_path: saved?.source_path ?? '',
    releases_filter: saved?.releases_filter ?? '',
    deploy_repo: saved?.deploy_repo ?? '',
    version_file: saved?.version_file ?? '',
    version_key: saved?.version_key ?? '',
  });
  let own = $state<JenkinsEnvPreset[] | null>(saved?.environments?.map(row) ?? null);
  // svelte-ignore state_referenced_locally
  const start = JSON.stringify([link, own]);
  const dirty = $derived(JSON.stringify([link, own]) !== start);
  let busy = $state(false);
  let error = $state('');

  const opt = (s: string) => s.trim() || undefined;
  async function save(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    busy = true;
    error = '';
    const body: JenkinsJobLink = {
      deploy_name: link.deploy_name.trim(),
      project: link.project.trim(),
      source_repo: opt(link.source_repo),
      source_path: opt(link.source_path),
      releases_filter: link.releases_filter.trim(),
      deploy_repo: opt(link.deploy_repo),
      version_file: opt(link.version_file),
      version_key: opt(link.version_key),
      environments: own?.map((p) => ({ name: p.name, branch: p.branch, path: opt(p.path ?? ''), argocd_app: opt(p.argocd_app ?? '') })),
    };
    try {
      const r = await envApi.saveLink(controller, job, body);
      await envStore.loadConfig(controller, true);
      envStore.forget(controller);
      toasts.success('Repository linked', `${job}: ${r.environments.length} environments from ${r.deploy_repo}`);
      onclose();
    } catch (err) {
      error = loadErrorText(err);
    } finally {
      busy = false;
    }
  }
  async function unlink(): Promise<void> {
    const ok = await confirmer.ask(`${job} loses its Environments tab. The presets and the deploy repository are not touched.`, {
      title: 'Remove the link?',
      confirmLabel: 'Remove link',
      danger: true,
    });
    if (!ok) return;
    busy = true;
    try {
      await envApi.removeLink(controller, job);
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

<Modal title="Linked repositories · {job}" width={820} {onclose} {dirty} bottom={viewport.isPhone}>
  <form id="jk-env-link" class="form" class:phone={viewport.isPhone} onsubmit={save}>
    <p class="hint">Optional. Environments are presets saved once on the connection; this job gives its deploy name. Every field can still be changed here.</p>
    <div class="grid">
      <div class="field">
        <label for="jk-el-name">Deploy name · {'{name}'}</label>
        <input id="jk-el-name" class="input mono" dir="ltr" required disabled={busy} bind:value={link.deploy_name} spellcheck="false" />
      </div>
      <div class="field">
        <label for="jk-el-project">Project · {'{project}'}</label>
        <input id="jk-el-project" class="input mono" dir="ltr" disabled={busy} bind:value={link.project} spellcheck="false" />
      </div>
    </div>

    <h5>
      Environments
      {#if presets && !own}<span class="hint">· preset “{presets.name || 'presets'}”</span>{/if}
      <button type="button" class="linkish" onclick={() => (presetsOpen = true)}>{presets ? 'Edit presets…' : 'Create presets…'}</button>
    </h5>
    {#if own}
      <EnvRowsEditor bind:rows={own} disabled={busy} />
      {#if presets}<button type="button" class="btn small" disabled={busy} onclick={() => (own = null)}>Use the presets again</button>{/if}
    {:else if presets}
      <ul class="presets">
        {#each presets.presets as p (p.name)}
          <li><span>{p.name}</span><code>{p.branch}{p.path ? ` · ${p.path}` : ''}</code></li>
        {/each}
      </ul>
      <button type="button" class="btn small" disabled={busy} onclick={() => (own = presets.presets.map(row))}>Change for this job…</button>
    {:else}
      <p class="hint">No presets on this connection yet: create them, or list this job’s environments by hand.</p>
      <button type="button" class="btn small" disabled={busy} onclick={() => (own = [{ name: '', branch: '', path: '', argocd_app: '' }])}>List them for this job</button>
    {/if}

    <details open={!!(saved?.deploy_repo || saved?.version_file || saved?.version_key)}>
      <summary>Deploy repository and version (this job only)</summary>
      <div class="grid">
        <div class="field wide">
          <label for="jk-el-repo">Deploy repository</label>
          <input id="jk-el-repo" class="input mono" dir="ltr" placeholder={presets?.deploy_repo ?? 'git@example.com:acme/deploy.git'} disabled={busy} bind:value={link.deploy_repo} spellcheck="false" />
        </div>
        <div class="field">
          <label for="jk-el-file">Version file</label>
          <input id="jk-el-file" class="input mono" dir="ltr" placeholder={presets?.version_file ?? 'values.yml'} disabled={busy} bind:value={link.version_file} spellcheck="false" />
        </div>
        <div class="field">
          <label for="jk-el-key">Version key</label>
          <input id="jk-el-key" class="input mono" dir="ltr" placeholder={presets?.version_key || 'commit subject'} disabled={busy} bind:value={link.version_key} spellcheck="false" />
        </div>
      </div>
    </details>

    <h5>Source repository <span class="hint">· optional</span></h5>
    <div class="grid">
      <div class="field wide">
        <label for="jk-el-src">Repository</label>
        <input id="jk-el-src" class="input mono" dir="ltr" placeholder="git@example.com:acme/shop.git" disabled={busy} bind:value={link.source_repo} spellcheck="false" />
      </div>
      <div class="field">
        <label for="jk-el-srcpath">Folder (monorepo)</label>
        <input id="jk-el-srcpath" class="input mono" dir="ltr" placeholder="services/{'{name}'}" disabled={busy} bind:value={link.source_path} spellcheck="false" />
      </div>
      <div class="field">
        <label for="jk-el-filter">Releases: name contains</label>
        <input id="jk-el-filter" class="input mono" dir="ltr" placeholder="release, hf" disabled={busy} bind:value={link.releases_filter} spellcheck="false" />
      </div>
    </div>
    {#if error}<Notice tone="danger">{error}</Notice>{/if}
  </form>
  {#snippet footer()}
    {#if saved}<button type="button" class="btn danger-text" disabled={busy} onclick={unlink}>Remove link…</button>{/if}
    <span class="spacer"></span>
    <button type="button" class="btn" disabled={busy} onclick={onclose}>Cancel</button>
    <button type="submit" form="jk-env-link" class="btn primary" disabled={busy || (!dirty && !!saved)} data-testid="jk-env-link-save">{busy ? 'Saving…' : 'Save'}</button>
  {/snippet}
</Modal>

{#if presetsOpen && PresetsEditor.component}
  <PresetsEditor.component {controller} onclose={() => (presetsOpen = false)} />
{/if}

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
    display: flex;
    gap: 6px;
    align-items: baseline;
    flex-wrap: wrap;
  }
  .hint {
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: normal;
  }
  .presets {
    list-style: none;
    margin: 0;
    padding: 0;
    font-size: var(--fs-s);
  }
  .presets li {
    display: grid;
    grid-template-columns: minmax(100px, 160px) minmax(0, 1fr);
    gap: 8px;
    padding-block: 2px;
  }
  .presets code {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  summary {
    cursor: pointer;
    font-size: var(--fs-s);
    padding-block: 4px;
  }
  .linkish {
    background: none;
    border: 0;
    padding: 0;
    font: inherit;
    font-weight: normal;
    color: var(--accent-text);
    cursor: pointer;
  }
  .small {
    align-self: flex-start;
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
