<script lang="ts">
  // Editable environment rows (name, branch, path, Argo CD application) for
  // the presets and for a job's own list. Templates take {name} and {project}.
  import Icon from '../../../../lib/components/Icon.svelte';
  import type { JenkinsEnvPreset } from '../../../../lib/api/types';

  interface Props {
    rows: JenkinsEnvPreset[];
    disabled?: boolean;
  }
  let { rows = $bindable(), disabled = false }: Props = $props();
</script>

<div class="rows" role="table" aria-label="Environments">
  <div class="r head" role="row">
    <span role="columnheader">Name</span>
    <span role="columnheader">Branch</span>
    <span role="columnheader">Path in the repository</span>
    <span role="columnheader">Argo CD application</span>
    <span role="columnheader"><span class="sr-only">Remove</span></span>
  </div>
  {#each rows as r, i (i)}
    <div class="r" role="row">
      <!-- The labels show on a phone, where the column headers are gone. -->
      <label class="cell"><span class="lbl">Name</span><input class="input" dir="auto" aria-label="Name" placeholder="Production" {disabled} bind:value={r.name} /></label>
      <label class="cell"><span class="lbl">Branch</span><input class="input mono" dir="ltr" aria-label="Branch" placeholder="eu/production/{'{project}'}/{'{name}'}" {disabled} bind:value={r.branch} spellcheck="false" /></label>
      <label class="cell"><span class="lbl">Path</span><input class="input mono" dir="ltr" aria-label="Path" placeholder="root" {disabled} bind:value={r.path} spellcheck="false" /></label>
      <label class="cell"><span class="lbl">Argo CD application</span><input class="input mono" dir="ltr" aria-label="Argo CD application" placeholder="optional" {disabled} bind:value={r.argocd_app} spellcheck="false" /></label>
      <button type="button" class="btn icon del" aria-label="Remove {r.name || 'environment'}" title="Remove" {disabled} onclick={() => rows.splice(i, 1)}>
        <Icon name="trash" size={13} />
      </button>
    </div>
  {/each}
  <button type="button" class="btn add" {disabled} onclick={() => rows.push({ name: '', branch: '', path: '', argocd_app: '' })}>
    <Icon name="plus" size={13} /> Add environment
  </button>
</div>

<style>
  .rows {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .r {
    display: grid;
    grid-template-columns: minmax(90px, 1fr) minmax(140px, 2fr) minmax(110px, 1.4fr) minmax(110px, 1.4fr) auto;
    gap: 6px;
    align-items: center;
  }
  .head {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .cell {
    display: contents;
  }
  .lbl {
    display: none;
  }
  .add {
    align-self: flex-start;
  }
  .sr-only {
    position: absolute;
    inline-size: 1px;
    block-size: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
  @media (max-width: 640px) {
    .r {
      grid-template-columns: 1fr auto;
      padding-block-end: 8px;
      border-block-end: 1px solid var(--border);
    }
    .cell {
      display: flex;
      flex-direction: column;
      gap: 2px;
      grid-column: 1 / -1;
    }
    .cell:first-child {
      grid-column: 1;
    }
    .del {
      grid-row: 1;
      grid-column: 2;
      align-self: end;
    }
    .lbl {
      display: block;
      font-size: var(--fs-xs);
      color: var(--text-dim);
    }
    .cell > input,
    .del {
      min-block-size: 44px;
      min-inline-size: 44px;
    }
    .head {
      display: none;
    }
  }
</style>
