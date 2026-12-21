<script lang="ts">
  import { formatDateTime } from '../../../lib/intlCache';
  // Review a stopped recording as an editable workflow draft (backlog X4).
  // Everything here is local until Create: change a build number (a second
  // build replaces the recorded one), drop steps, add a condition, preview the
  // replay with these inputs. Outward actions keep a Human Approval in front of
  // them. Close keeps the draft; Discard forgets it; neither creates, runs or
  // schedules anything. Create saves a workflow (no trigger, no schedule) and
  // opens it in the editor.
  import Modal from '../../../lib/components/Modal.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { api } from '../../../lib/api/client';
  import type { Workflow } from '../../../lib/api/types';
  import { loadErrorText } from '../../../lib/loadError';
  import { toasts } from '../../../lib/toast.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { clearDraft } from './recorder.svelte';
  import { describeAction, type StoredRecording } from './recordingModel';
  import { buildNumberProblem, createBody, defaultName, draftFrom, preview, problems, type DraftEdits } from './recordingDraft';

  interface Props {
    stored: StoredRecording;
    workspaceId: string;
    userId: string;
    onclose: (created: Workflow | null) => void;
  }
  let { stored, workspaceId, userId, onclose }: Props = $props();

  const draft = $derived(draftFrom(stored.actions));
  let name = $state('');
  let values = $state<Record<string, string>>({});
  let excluded = $state.raw<string[]>([]);
  let conditions = $state<Record<string, string>>({});
  let tried = $state(false);
  let busy = $state(false);
  let error = $state('');
  let seeded = false;
  $effect.pre(() => {
    if (seeded) return;
    seeded = true;
    name = defaultName(draft);
    values = Object.fromEntries(draft.params.map((p) => [p.key, String(p.recorded)]));
  });

  const excludedSet = $derived(new Set(excluded));
  const edits = $derived<DraftEdits>({ name, values, excluded: excludedSet, conditions });
  const lines = $derived(preview(draft, edits));
  const issues = $derived(problems(draft, edits));
  const when = $derived(formatDateTime(stored.recordedAt));
  const toggle = (id: string, on: boolean) => {
    excluded = on ? excluded.filter((x) => x !== id) : [...excluded, id];
  };

  async function create(): Promise<void> {
    tried = true;
    error = '';
    if (issues.length || busy) return;
    if (ws.currentId !== workspaceId || auth.me?.id !== userId) {
      error = 'This draft belongs to another workspace. Switch back to it to create the workflow.';
      return;
    }
    busy = true;
    try {
      const wf = await api.post<Workflow>(`/workspaces/${encodeURIComponent(workspaceId)}/workflows`, createBody(draft, edits));
      clearDraft(userId, workspaceId);
      toasts.success(`Created “${wf.name}”`, 'Opened in the editor. Nothing ran, and no trigger or schedule was added.');
      onclose(wf);
    } catch (e) {
      error = 'Couldn’t create the workflow. ' + loadErrorText(e);
    } finally {
      busy = false;
    }
  }

  // Asked inline: this dialog is mounted on <body>, above the shared confirm.
  let confirming = $state(false);
  function discard(): void {
    clearDraft(userId, workspaceId);
    toasts.info('Recorded draft discarded', 'Nothing was kept.');
    onclose(null);
  }
</script>

<Modal title="Review recorded workflow" width={680} onclose={() => onclose(null)} dismissable={!busy}>
  <div class="rr" data-testid="wf-rec-review">
    <p class="rr-intro">
      Recorded {when} · {stored.actions.length} {stored.actions.length === 1 ? 'action' : 'actions'}.
      This is a draft on this device: nothing has been sent, saved or run.
    </p>

    <label class="rr-field">
      <span>Name</span>
      <input type="text" dir="auto" bind:value={name} data-testid="wf-rec-name" />
    </label>

    {#if draft.params.length}
      <section aria-labelledby="rr-params">
        <h3 id="rr-params">Parameters</h3>
        <p class="rr-dim">Asked each time the workflow runs. Change a build number to preview it with another build.</p>
        {#each draft.params as p (p.key)}
          {@const why = buildNumberProblem(values[p.key])}
          <label class="rr-field">
            <span>{p.label}</span>
            <input type="text" dir="ltr" inputmode="numeric" bind:value={values[p.key]} aria-invalid={!!why}
              aria-describedby={'rr-hint-' + p.key} data-testid={'wf-rec-param-' + p.key} />
            <span class="rr-dim" id={'rr-hint-' + p.key}>{#if why && tried}<span class="rr-err">{why}</span>{:else}Recorded: #{p.recorded} · controller {p.controller}{/if}</span>
          </label>
        {/each}
      </section>
    {/if}

    <section aria-labelledby="rr-steps">
      <h3 id="rr-steps">Steps</h3>
      <ol class="rr-steps">
        {#each draft.steps as s (s.id)}
          {@const on = !excludedSet.has(s.id)}
          <li class="rr-step" class:off={!on} data-testid={'wf-rec-step-' + s.id}>
            <label class="rr-check">
              <input type="checkbox" checked={on} onchange={(e) => toggle(s.id, e.currentTarget.checked)} />
              <span>{s.label}</span>
            </label>
            <span class="rr-tag" class:outward={s.kind === 'manual'}>{s.kind === 'manual' ? 'Outward · stops for approval' : s.kind === 'read' ? 'Saved GET · review destination' : 'Supervised investigation'}</span>
            {#if on}
              <label class="rr-field rr-cond">
                <span>Only run when (optional)</span>
                <input type="text" dir="ltr" placeholder={'e.g. input.' + (draft.params[0]?.key ?? 'build') + ' != ""'}
                  bind:value={conditions[s.id]} data-testid={'wf-rec-cond-' + s.id} />
              </label>
            {/if}
          </li>
        {/each}
      </ol>
    </section>

    {#if draft.unsupported.length}
      <section aria-labelledby="rr-unsupported">
        <h3 id="rr-unsupported">Not automated</h3>
        <ul class="rr-list" data-testid="wf-rec-unsupported">
          {#each draft.unsupported as u, i (i)}<li><Icon name="hand" size={12} /> {u}</li>{/each}
        </ul>
      </section>
    {/if}

    <section aria-labelledby="rr-perms">
      <h3 id="rr-perms">Needs permission to</h3>
      <ul class="rr-list" data-testid="wf-rec-permissions">
        {#each draft.permissions as p (p)}<li><Icon name="key" size={12} /> {p}</li>{:else}<li class="rr-dim">Nothing beyond running the workflow.</li>{/each}
      </ul>
    </section>

    {#if draft.removed.length}
      <details class="rr-removed">
        <summary>Removed {draft.removed.length} incidental {draft.removed.length === 1 ? 'step' : 'steps'} · navigation and repeated visits</summary>
        <ul class="rr-list">
          {#each draft.removed as r, i (i)}<li>{describeAction(r)}</li>{/each}
        </ul>
      </details>
    {/if}

    <section aria-labelledby="rr-preview">
      <h3 id="rr-preview">Preview with these inputs</h3>
      <ol class="rr-preview" data-testid="wf-rec-preview">
        {#each lines as l (l.id)}
          <li class:stop={l.stop} class:manual={l.manual}>
            {#if l.stop}<Icon name="pause" size={12} />{:else if l.manual}<Icon name="hand" size={12} />{:else}<Icon name="step" size={12} />{/if}
            <span>{l.text}{#if l.condition} <span class="rr-dim">— only when {l.condition}</span>{/if}</span>
          </li>
        {:else}
          <li class="rr-dim">No steps kept.</li>
        {/each}
      </ol>
      <p class="rr-dim">A preview only. Nothing runs until you start the saved workflow, and every outward step waits for your approval.</p>
    </section>

    {#if (tried && issues.length) || error}
      <p class="rr-err" data-testid="wf-rec-error" use:announceShown={{ text: error || issues[0] || '', assertive: true }}>{error || issues[0]}</p>
    {/if}
  </div>
  {#snippet footer()}
    {#if confirming}
      <span class="rr-ask" role="group" aria-label="Discard the draft?" data-testid="wf-rec-discard-ask">Forget this draft? Nothing was sent, saved or run.</span>
      <span class="rr-grow"></span>
      <button type="button" class="btn" onclick={() => (confirming = false)}>Keep draft</button>
      <button type="button" class="btn danger-solid" onclick={discard} data-testid="wf-rec-discard-yes">Discard draft</button>
    {:else}
      <button type="button" class="btn ghost" disabled={busy} onclick={() => (confirming = true)}><Icon name="trash" size={13} /> Discard draft…</button>
      <span class="rr-grow"></span>
      <button type="button" class="btn" disabled={busy} onclick={() => onclose(null)}>Close</button>
      <button type="button" class="btn primary" disabled={busy} onclick={create} data-testid="wf-rec-create">
        {#if busy}<span class="spinner" style="--spinner-size: 11px" aria-hidden="true"></span> Creating…{:else}Create workflow{/if}
      </button>
    {/if}
  {/snippet}
</Modal>

<style>
  .rr {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    min-inline-size: 0;
  }
  .rr-intro,
  h3 {
    margin: 0;
  }
  h3 {
    margin-block-end: var(--sp-2);
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .rr-dim {
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .rr-err {
    margin: 0;
    color: var(--danger);
    font-size: var(--fs-s);
  }
  .rr-field {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    font-size: var(--fs-s);
  }
  .rr-field input[type='text'] {
    inline-size: 100%;
    min-inline-size: 0;
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
  }
  .rr-steps,
  .rr-preview,
  .rr-list {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .rr-step {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2) var(--sp-3);
    padding: var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
  }
  .rr-step.off {
    opacity: 0.7;
  }
  .rr-check {
    display: flex;
    flex: 1;
    align-items: center;
    gap: var(--sp-2);
    min-inline-size: 0;
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .rr-tag {
    padding: 1px 8px;
    border-radius: var(--radius-s);
    background: var(--info-soft);
    font-size: var(--fs-s);
  }
  .rr-tag.outward {
    background: var(--warning-soft);
  }
  .rr-cond {
    flex-basis: 100%;
  }
  .rr-list li,
  .rr-preview li {
    display: flex;
    align-items: baseline;
    gap: var(--sp-2);
    font-size: var(--fs-s);
    overflow-wrap: anywhere;
  }
  .rr-preview li.stop {
    font-weight: 600;
  }
  .rr-removed summary {
    cursor: pointer;
    font-size: var(--fs-s);
  }
  .rr-grow {
    flex: 1;
  }
  .rr-ask {
    font-size: var(--fs-s);
  }
</style>
