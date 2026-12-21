<script lang="ts">
  import { keyAt } from '../../../../lib/eachKeys';
  // Answering a build's input step (design ci-redesign §5, mockups 2 / phone 4).
  // What is being approved comes first, then the step's own fields, then the
  // production gate. Proceed and Abort both confirm and name the Jenkins user
  // the answer is sent as; on a production step (the controller's `prod` tag
  // or its production pattern in the message / id / stage) the job's name is
  // typed first. A kind Otto cannot fill sends the person to Jenkins.
  //
  // The half-filled form is kept (inputModel drafts) while the person looks
  // away — Esc, ✕, the backdrop or leaving the page keep it; Cancel and a sent
  // answer clear it. On a phone the dialog is a bottom sheet, every control
  // 44 px and the actions in thumb reach.
  import Modal from '../../../../lib/components/Modal.svelte';
  import LoadState from '../../../../lib/components/LoadState.svelte';
  import EnvBadge from '../../../../lib/components/EnvBadge.svelte';
  import { confirmer } from '../../../../lib/confirm.svelte';
  import { toasts } from '../../../../lib/toast.svelte';
  import { loadErrorText } from '../../../../lib/loadError';
  import { openExternal } from '../../../../lib/external';
  import type { JenkinsController, JenkinsInputStep, JenkinsPendingInputs } from '../../../../lib/api/types';
  import { jobLabel } from '../jenkinsModel';
  import { inputApi } from './inputApi';
  import {
    FILLABLE,
    clearDraft,
    draftKey,
    initialValues,
    loadDraft,
    payload,
    saveDraft,
    typedOk,
    type InputValues,
  } from './inputModel';

  interface Props {
    controller: Pick<JenkinsController, 'id' | 'name' | 'environment'>;
    job: string;
    number: number;
    /** Open on this step (several can wait); default the first. */
    inputId?: string;
    onclose: () => void;
    /** The answer reached Jenkins (refresh the build). */
    onanswered?: (proceeded: boolean) => void;
    /** What the build page knows about what is approved (version, branch, stages, tests). */
    facts?: { label: string; value: string }[];
    /** Without CI/CD edit the step is shown read-only. */
    canAnswer?: boolean;
  }
  let { controller, job, number, inputId, onclose, onanswered, facts = [], canAnswer = true }: Props = $props();
  const uid = $props.id();

  let data = $state.raw<JenkinsPendingInputs | null>(null);
  let error = $state('');
  let loading = $state(true);
  let busy = $state(false);
  let sendError = $state('');
  // svelte-ignore state_referenced_locally
  let stepId = $state(inputId ?? '');
  let values = $state<InputValues>({});
  let typed = $state('');

  const step = $derived<JenkinsInputStep | undefined>(data?.inputs.find((s) => s.id === stepId) ?? data?.inputs[0]);
  const key = $derived(step ? draftKey(controller.id, job, number, step.id) : '');
  const label = $derived(jobLabel(job));
  const ready = $derived(!!step && step.fillable && typedOk(step, typed, label));

  let loadReqId = 0;
  async function load(): Promise<void> {
    const reqId = ++loadReqId;
    loading = true;
    error = '';
    try {
      const next = await inputApi.pending(controller.id, job, number);
      if (reqId !== loadReqId) return;
      data = next;
    } catch (e) {
      if (reqId === loadReqId) error = loadErrorText(e);
    } finally {
      if (reqId === loadReqId) loading = false;
    }
  }
  void load();

  // A new step (first load, or another picked): its fields, with the kept draft.
  let filledFor = '';
  $effect(() => {
    if (!step || filledFor === key) return;
    filledFor = key;
    values = initialValues(step.parameters, loadDraft(key));
    typed = '';
  });
  // Keep every change (not the password).
  $effect(() => {
    const snapshot = $state.snapshot(values) as InputValues;
    if (step && filledFor === key) saveDraft(key, step.parameters, snapshot);
  });

  const who = $derived(data?.as_user_name || data?.as_user || 'the controller’s Jenkins user');

  async function answer(proceed: boolean): Promise<void> {
    if (!step || busy) return;
    if (proceed && !typedOk(step, typed, label)) return;
    const where = `${label} #${number} on ${controller.name}`;
    const ok = await confirmer.ask(
      proceed
        ? `“${step.message}” — ${where}. Your answer is sent to Jenkins as ${who}; everyone who can see this build sees it.`
        : `The build stops at “${step.message}” and Jenkins marks it Aborted — ${where}. Sent as ${who}.`,
      proceed
        ? { title: `${step.proceed_text || 'Proceed'}?`, confirmLabel: step.proceed_text || 'Proceed', danger: step.production }
        : { title: 'Abort the build?', confirmLabel: 'Abort build', danger: true },
    );
    if (!ok) return;
    busy = true;
    sendError = '';
    try {
      const body = { job, number, input_id: step.id, confirm_name: job };
      if (proceed) await inputApi.proceed(controller.id, { ...body, values: payload(step.parameters, values) });
      else await inputApi.abort(controller.id, body);
      clearDraft(key);
      toasts.success(proceed ? 'Answer sent' : 'Abort sent', `${where} · as ${who}`);
      onanswered?.(proceed);
      onclose();
    } catch (e) {
      sendError = loadErrorText(e);
    } finally {
      busy = false;
    }
  }

  function cancel(): void {
    if (key) clearDraft(key);
    onclose();
  }

  const toggle = (name: string, choice: string, on: boolean) => {
    const cur = (values[name] as string[]) ?? [];
    values[name] = on ? [...cur.filter((c) => c !== choice), choice] : cur.filter((c) => c !== choice);
  };
</script>

<Modal
  title={!canAnswer ? 'Input step' : step?.production ? 'Approve to production' : 'Answer the input step'}
  width={560}
  bottom
  dismissable={!busy}
  onclose={() => { if (!busy) onclose(); }}
>
  <LoadState what="the input step" {loading} {error} empty={!!data && data.inputs.length === 0} onretry={load} variant="panel">
    {#snippet emptyView()}
      <p class="lead">{label} #{number} is no longer waiting for input.</p>
    {/snippet}
    {#if step && data}
      <div class="body" data-testid="jk-input">
        <p class="lead">
          <strong>{label} #{number}</strong> is paused on an input step.{#if canAnswer}{' '}Your answer is sent to Jenkins as
          <strong>{who}</strong> and everyone who can see this build sees it.{/if}
        </p>
        {#if data.inputs.length > 1}
          <label class="field">
            <span>Step</span>
            <select class="input" bind:value={stepId} disabled={busy}>
              {#each data.inputs as s (s.id)}<option value={s.id}>{s.message || s.id}</option>{/each}
            </select>
          </label>
        {/if}
        <dl class="what">
          <dt>Asks</dt>
          <dd>{step.message || step.id}</dd>
          <dt>Build</dt>
          <dd class="mono">{label} #{number}</dd>
          {#each facts as f (f.label)}<dt>{f.label}</dt><dd class:mono={f.label !== 'Before this step'}>{f.value}</dd>{/each}
          <dt>Controller</dt>
          <dd>{controller.name} <EnvBadge env={controller.environment} /></dd>
          {#if step.stage}<dt>Stage</dt><dd>{step.stage}</dd>{/if}
          {#if step.submitter}<dt>Who may answer</dt><dd>{step.submitter}</dd>{/if}
        </dl>

        {#if !canAnswer}
          <p class="note" data-testid="jk-input-readonly">You can’t answer this step: answering needs edit access to CI/CD in Otto.</p>
        {/if}
        {#if !step.fillable && canAnswer}
          <div class="note" data-testid="jk-input-jenkins">
            <span>This step asks for a field Otto can’t fill ({step.parameters.filter((p) => !FILLABLE.has(p.kind)).map((p) => p.name).join(', ')}).</span>
            <button type="button" class="btn primary" onclick={() => void openExternal(step!.jenkins_url)}>Answer in Jenkins</button>
          </div>
        {:else}
          {#each step.parameters as p (p.name)}
            {@const id = `${uid}-${p.name}`}
            {@const grouped = p.kind === 'boolean' || p.kind === 'multi_select' || p.kind === 'radio'}
            <div class="field" role={p.kind === 'radio' ? 'radiogroup' : grouped ? 'group' : undefined} aria-labelledby={grouped ? `${id}-l` : undefined}>
              <label id={`${id}-l`} for={id} class="name">{p.name}{p.description ? ` — ${p.description}` : ''}</label>
              {#if !canAnswer}
                <span class="ro mono">{p.kind === 'password' ? '•••' : Array.isArray(p.default) ? p.default.join(', ') : String(p.default ?? '')}{p.choices?.length ? ` (${p.choices.join(' / ')})` : ''}</span>
              {:else if p.kind === 'boolean'}
                <div class="seg">
                  <button type="button" {id} class="opt" aria-pressed={values[p.name] === true} disabled={busy} onclick={() => (values[p.name] = true)}>Yes</button>
                  <button type="button" class="opt" aria-pressed={values[p.name] === false} disabled={busy} onclick={() => (values[p.name] = false)}>No</button>
                </div>
              {:else if p.kind === 'multi_select'}
                {#each p.choices ?? [] as c, ci (keyAt(c, ci))}
                  <label class="jk-irow">
                    <input type="checkbox" disabled={busy} checked={(values[p.name] as string[] | undefined)?.includes(c)} onchange={(e) => toggle(p.name, c, e.currentTarget.checked)} />
                    <span>{c}</span>
                  </label>
                {/each}
              {:else if p.kind === 'radio'}
                {#each p.choices ?? [] as c, ci (keyAt(c, ci))}
                  <label class="jk-irow">
                    <input type="radio" name={id} value={c} disabled={busy} bind:group={values[p.name]} />
                    <span>{c}</span>
                  </label>
                {/each}
              {:else if p.kind === 'choice'}
                <select {id} class="input" disabled={busy} bind:value={values[p.name]}>
                  {#each p.choices ?? [] as c, ci (keyAt(c, ci))}<option value={c}>{c}</option>{/each}
                </select>
              {:else if p.kind === 'text'}
                <textarea {id} class="input mono ta" rows="4" dir="auto" disabled={busy} bind:value={values[p.name]}></textarea>
              {:else}
                <input
                  {id}
                  class="input"
                  dir="auto"
                  type={p.kind === 'password' ? 'password' : 'text'}
                  autocomplete="off"
                  disabled={busy}
                  placeholder={p.kind === 'password' ? 'Leave empty to use the step’s default' : ''}
                  bind:value={values[p.name]}
                />
              {/if}
            </div>
          {/each}
        {/if}

        {#if step.production && canAnswer}
          <div class="prod" data-testid="jk-input-prod">
            <label for={`${uid}-typed`}><strong>This is a production step.</strong> Type <span class="mono">{label}</span> to confirm.</label>
            <input id={`${uid}-typed`} class="input mono" dir="ltr" autocomplete="off" spellcheck="false" placeholder={label} disabled={busy} bind:value={typed} />
          </div>
        {/if}
        {#if sendError}
          <LoadState variant="compact" what="the answer" errorTitle="Couldn’t send the answer" error={sendError} empty={false} />
        {/if}
      </div>
    {/if}
  </LoadState>
  {#snippet footer()}
    {#if step && canAnswer}
      <button type="button" class="btn danger-text" disabled={busy} onclick={() => void answer(false)} data-testid="jk-input-abort">Abort build…</button>
    {/if}
    <span class="spacer"></span>
    <button type="button" class="btn" disabled={busy} onclick={canAnswer ? cancel : onclose}>{canAnswer ? 'Cancel' : 'Close'}</button>
    {#if step?.fillable && canAnswer}
      <button type="button" class="btn primary" disabled={busy || !ready} onclick={() => void answer(true)} data-testid="jk-input-proceed">{busy ? 'Sending…' : step.proceed_text || 'Proceed'}</button>
    {/if}
  {/snippet}
</Modal>

<style>
  .body {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .lead {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .lead strong {
    color: var(--text);
  }
  .what {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 4px 16px;
    margin: 0;
    padding: 10px 12px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-m);
    font-size: var(--fs-s);
  }
  .what dt {
    color: var(--text-dim);
  }
  .what dd {
    margin: 0;
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .name {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .seg {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 4px;
  }
  .opt {
    min-block-size: 32px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text);
    font: inherit;
    cursor: pointer;
  }
  .opt[aria-pressed='true'] {
    border-color: var(--accent-solid);
    background: var(--accent-soft);
    color: var(--accent-text);
    font-weight: 600;
  }
  .jk-irow {
    display: flex;
    align-items: center;
    gap: 10px;
    min-block-size: 32px;
    padding-inline: 10px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .ro {
    font-size: var(--fs-s);
    overflow-wrap: anywhere;
  }
  .ta {
    height: auto;
    padding-block: 4px;
  }
  .note,
  .prod {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    border-radius: var(--radius-m);
    font-size: var(--fs-s);
  }
  .note {
    background: var(--info-soft);
  }
  .note :global(.btn) {
    align-self: flex-start;
  }
  .prod {
    border: 1px solid var(--danger);
    background: var(--danger-soft);
  }
  .danger-text {
    color: var(--danger);
  }
  .spacer {
    flex: 1;
  }
  /* Phone: one hand — every control a finger wide. */
  @media (max-width: 640px), (pointer: coarse) {
    .opt,
    .jk-irow,
    .field :global(.input) {
      min-block-size: 44px;
    }
  }
</style>
