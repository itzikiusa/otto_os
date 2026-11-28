<script lang="ts">
  // The Build form for a parameterized job (design §3: "Build" opens it).
  // Fields follow Jenkins' parameter kinds; a password left empty is not sent
  // (Jenkins uses its default), nor is a kind Otto cannot fill (File, Run,
  // Credentials, plugin kinds): it shows read-only with its default.
  // Submitting hands the values to the console, which asks the confirmation
  // (decision 8) before anything is sent; the form stays open until then.
  import Modal from '../../../lib/components/Modal.svelte';
  import type { JenkinsParamDef } from '../../../lib/api/types';

  interface Props {
    job: string;
    params: JenkinsParamDef[];
    onsubmit: (values: Record<string, string>) => void;
    onclose: () => void;
  }
  let { job, params, onsubmit, onclose }: Props = $props();

  const KNOWN = new Set(['string', 'text', 'boolean', 'choice', 'password']);
  const initial = (p: JenkinsParamDef): string =>
    p.kind === 'password' ? '' : p.default === undefined || p.default === null ? (p.choices?.[0] ?? '') : String(p.default);
  // svelte-ignore state_referenced_locally
  let values = $state<Record<string, string>>(Object.fromEntries(params.map((p) => [p.name, initial(p)])));

  function submit(e: SubmitEvent): void {
    e.preventDefault();
    const out: Record<string, string> = {};
    for (const p of params) {
      const v = values[p.name] ?? '';
      if (!KNOWN.has(p.kind) || (p.kind === 'password' && v === '')) continue;
      out[p.name] = v;
    }
    onsubmit(out);
  }
</script>

<Modal title="Build {job}" width={520} {onclose}>
  <form id="jk-params" class="form" onsubmit={submit} data-testid="jk-params">
    {#each params as p (p.name)}
      {@const id = `jk-p-${p.name}`}
      {#if !KNOWN.has(p.kind)}
        <div class="field" data-param-unknown={p.name}>
          <span class="field-label mono">{p.name}</span>
          <span class="hint">{p.kind.replace(/ParameterDefinition$/, '')} parameter: Otto can’t fill this kind, so Jenkins uses its default{p.default !== undefined && p.default !== null && p.default !== '' ? ` (${String(p.default)})` : ''}.</span>
          {#if p.description}<span class="hint">{p.description}</span>{/if}
        </div>
      {:else if p.kind === 'boolean'}
        <label class="check">
          <input type="checkbox" checked={values[p.name] === 'true'} onchange={(e) => (values[p.name] = String(e.currentTarget.checked))} data-param={p.name} />
          <span class="mono">{p.name}</span>
        </label>
        {#if p.description}<p class="hint desc">{p.description}</p>{/if}
      {:else}
        <div class="field">
          <label for={id} class="mono">{p.name}</label>
          {#if p.kind === 'choice'}
            <select {id} class="input" bind:value={values[p.name]} data-param={p.name}>
              {#each p.choices ?? [] as c (c)}<option value={c}>{c}</option>{/each}
            </select>
          {:else if p.kind === 'text'}
            <textarea {id} class="input mono jk-ta" rows="4" dir="auto" bind:value={values[p.name]} data-param={p.name}></textarea>
          {:else}
            <input
              {id}
              class="input"
              class:mono={p.kind !== 'string'}
              dir="auto"
              type={p.kind === 'password' ? 'password' : 'text'}
              autocomplete="off"
              placeholder={p.kind === 'password' ? 'Leave empty to use the job’s default' : ''}
              bind:value={values[p.name]}
              data-param={p.name}
            />
          {/if}
          {#if p.description}<span class="hint">{p.description}</span>{/if}
        </div>
      {/if}
    {/each}
  </form>
  {#snippet footer()}
    <span class="spacer"></span>
    <button type="button" class="btn" onclick={onclose}>Cancel</button>
    <button type="submit" form="jk-params" class="btn primary" data-testid="jk-params-build">Build…</button>
  {/snippet}
</Modal>

<style>
  .form {
    display: flex;
    flex-direction: column;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
    margin-bottom: 4px;
  }
  .desc {
    margin: 0 0 12px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .jk-ta {
    height: auto;
    padding-block: 4px;
  }
  .spacer {
    flex: 1;
  }
</style>
