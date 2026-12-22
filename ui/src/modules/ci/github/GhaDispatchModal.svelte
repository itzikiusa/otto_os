<script lang="ts">
  import { keyAt } from '../../../lib/eachKeys';
  // Run workflow (`workflow_dispatch`): the ref, then the inputs the workflow
  // file declares at that ref, in its order — string, number, choice,
  // boolean and environment, the defaults filled in, required ones marked.
  // Run… confirms what runs, where and who sees it; an environment input
  // naming a production environment (the connection's words) asks for the
  // workflow's name to be typed. A workflow without `on: workflow_dispatch`
  // says so. On a phone the dialog is a bottom sheet with 44 px controls.
  import { untrack } from 'svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { ghaApi } from '../../../lib/api/gha';
  import type { GhaActionResult, GhaConnection, GhaDispatchForm, GhaDispatchInput } from '../../../lib/api/types';
  import { sendGhaAction, sentAs } from './ghaActions';
  import { isProdName } from './ghaModel';

  interface Props {
    conn: GhaConnection;
    repo: string;
    workflow: number;
    /** The ref to offer first (the open run's branch). */
    initialRef?: string;
    onclose: () => void;
    ondone: (res: GhaActionResult) => void;
  }
  let { conn, repo, workflow, initialRef, onclose, ondone }: Props = $props();
  const uid = $props.id();

  let form = $state.raw<GhaDispatchForm | null>(null);
  let error = $state('');
  let ref = $state(untrack(() => initialRef ?? ''));
  let values = $state<Record<string, string | boolean | number | undefined>>({});
  let previous: GhaDispatchForm | null = null;

  function defaultInput(i: GhaDispatchInput): string | boolean {
    if (i.type === 'boolean') return i.default === true || i.default === 'true';
    return String(i.default ?? (i.type === 'choice' ? (i.options?.[0] ?? '') : ''));
  }
  let busy = $state(false);

  let rev = 0;
  async function load(): Promise<void> {
    const r = ++rev;
    error = '';
    try {
      const f = await ghaApi.dispatchForm(conn.id, repo, workflow, ref.trim() || undefined);
      if (r !== rev) return;
      form = f;
      if (!ref.trim()) ref = f.ref;
      // Carry compatible edits across refs, never untouched defaults or a
      // selection the new workflow can no longer display.
      values = Object.fromEntries(f.inputs.map((i) => {
        const prior = previous?.inputs.find((p) => p.name === i.name);
        const v = values[i.name];
        const options = i.type === 'choice' ? i.options ?? [] : i.type === 'environment' ? f.environments : null;
        const edited = prior?.type === i.type && v != null && String(v) !== String(defaultInput(prior));
        return [i.name, edited && (!options || options.includes(String(v))) ? v : defaultInput(i)];
      }));
      previous = f;
    } catch (e) {
      if (r === rev) error = loadErrorText(e);
    }
  }
  void load();
  let refTimer: ReturnType<typeof setTimeout> | undefined;
  function refChanged(): void {
    // Invalidate even during the debounce, including any pending reply.
    rev++;
    form = null;
    error = '';
    clearTimeout(refTimer);
    refTimer = setTimeout(() => void load(), 400);
  }
  $effect(() => () => { rev++; clearTimeout(refTimer); });

  const missing = $derived(form?.inputs.filter((i) => i.required && i.type !== 'boolean' && String(values[i.name] ?? '').trim() === '').map((i) => i.name) ?? []);
  const prodEnv = $derived(form?.inputs.filter((i) => i.type === 'environment').map((i) => String(values[i.name] ?? '')).find((v) => isProdName(v, conn.prod_pattern)));
  const canRun = $derived(!!form?.dispatchable && !busy && !missing.length && form.ref === ref.trim());

  async function run(): Promise<void> {
    if (!form || !canRun) return;
    const current = form;
    const inputs: Record<string, string | boolean | number> = Object.create(null);
    for (const i of form.inputs) {
      const v = values[i.name];
      // Empty optional numbers and choices must be absent. The daemon
      // checks every supplied value against the workflow declaration.
      if (v == null || (v === '' && !i.required && (i.type === 'number' || i.type === 'choice'))) continue;
      inputs[i.name] = v;
    }
    const shown = Object.entries(inputs).map(([name, v]) => `${name}=${v}`).join(', ');
    const what = `${form.name} runs on ${repo} at ${ref.trim()}${shown ? ` with ${shown}` : ''}. ${sentAs(conn)}`;
    const ok = prodEnv
      ? (await confirmer.promptText(`${what}\n\nIt deploys to ${prodEnv}, a production environment. Type the workflow’s name to run it.`, { title: 'Run on production?', confirmLabel: 'Run workflow', mustMatch: form.name, danger: true, placeholder: form.name })) !== null
      : await confirmer.ask(what, { title: `Run ${form.name}?`, confirmLabel: 'Run workflow' });
    if (!ok || form !== current || !canRun) return;
    busy = true;
    const res = await sendGhaAction(conn, { action: 'dispatch', repo, workflow_id: workflow, ref: ref.trim(), inputs, confirm_name: form.name }, 'Workflow started', 'Couldn’t run the workflow');
    busy = false;
    if (res) ondone(res);
  }
</script>

<Modal title={form ? `Run ${form.name}` : 'Run workflow'} width={560} bottom dismissable={!busy} {onclose}>
  <div class="body" data-testid="gha-dispatch">
    <div class="field">
      <label for="{uid}-ref">Branch or tag</label>
      <input id="{uid}-ref" class="input mono" dir="ltr" bind:value={ref} disabled={busy} oninput={refChanged} placeholder={form?.default_branch ?? 'main'} autocapitalize="off" spellcheck={false} />
    </div>
    {#if error}
      <LoadState variant="compact" what="the workflow’s inputs" {error} onretry={() => void load()} empty />
    {:else if !form}
      <LoadState variant="compact" what="the workflow’s inputs" loading empty rows={3} />
    {:else if !form.dispatchable}
      <p class="note">{form.error ?? `${form.path} at ${form.ref} has no \`on: workflow_dispatch\`, so it can’t be run by hand.`}</p>
    {:else}
      {#if form.inputs.length === 0}<p class="note">This workflow takes no inputs.</p>{/if}
      {#each form.inputs as i (i.name)}
        {@const id = `${uid}-${i.name}`}
        <div class="field">
          <label for={id}>{i.name}{i.required ? ' *' : ''}{#if i.description}<span class="hint"> — {i.description}</span>{/if}</label>
          {#if i.type === 'boolean'}
            <label class="check"><input {id} type="checkbox" checked={values[i.name] === true} onchange={(e) => (values[i.name] = e.currentTarget.checked)} disabled={busy} /> <span>{values[i.name] === true ? 'true' : 'false'}</span></label>
          {:else if i.type === 'choice' || i.type === 'environment'}
            {@const opts = i.type === 'choice' ? (i.options ?? []) : form.environments}
            <select {id} class="input" bind:value={values[i.name]} disabled={busy}>
              {#if !i.required}<option value="">—</option>{/if}
              {#each opts as o, oi (keyAt(o, oi))}<option value={o}>{o}</option>{/each}
            </select>
          {:else}
            <input {id} class="input" dir="auto" type={i.type === 'number' ? 'number' : 'text'} bind:value={values[i.name]} disabled={busy} />
          {/if}
        </div>
      {/each}
      {#if prodEnv}<p class="note danger">{prodEnv} is a production environment: you will type the workflow’s name to run it.</p>{/if}
      <p class="hint">{sentAs(conn)}</p>
    {/if}
  </div>
  {#snippet footer()}
    <span class="spacer"></span>
    <button type="button" class="btn" disabled={busy} onclick={onclose}>Cancel</button>
    <button type="button" class="btn primary" disabled={!canRun} title={missing.length ? `Fill in ${missing.join(', ')}` : undefined} onclick={() => void run()} data-testid="gha-dispatch-run">{busy ? 'Starting…' : 'Run workflow…'}</button>
  {/snippet}
</Modal>

<style>
  .body {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .field {
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    min-block-size: 32px;
  }
  .note,
  .hint {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .note.danger {
    color: var(--danger);
  }
  .spacer {
    flex: 1;
  }
  .mono {
    font-family: var(--font-mono);
  }
  @media (pointer: coarse) {
    .body :global(.input),
    .check {
      min-block-size: 44px;
    }
  }
</style>
