<script lang="ts">
  // Review pending deployments (the Jenkins approval experience, DESIGN §5):
  // what is being approved first — the run, its commit and branch, who
  // started it, how far its jobs got — then the environments waiting (those
  // the account may approve ticked), the reviewers GitHub asks for and a
  // comment. Approve and Reject both confirm and say who the answer is sent as;
  // a production environment (the connection's words) also needs the
  // workflow's name typed. On a phone the dialog is a bottom sheet, every
  // control 44 px. Without CI/CD edit it is read-only.
  import { untrack } from 'svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import type { GhaActionResult, GhaConnection, GhaJob, GhaPendingDeployment, GhaRun } from '../../../lib/api/types';
  import { runLabel, sendGhaAction, sentAs } from './ghaActions';
  import { refText } from './ghaModel';

  interface Props {
    conn: GhaConnection;
    run: GhaRun;
    jobs: GhaJob[];
    pending: GhaPendingDeployment[];
    canAnswer: boolean;
    /** When opened from a specific waiting job's blocker link, pre-select only that environment (OT-25.15). */
    initialEnvironmentId?: number;
    onclose: () => void;
    ondone: (res: GhaActionResult) => void;
  }
  let { conn, run, jobs, pending, canAnswer, initialEnvironmentId, onclose, ondone }: Props = $props();
  const uid = $props.id();

  let picked = $state.raw<number[]>(
    untrack(() => {
      if (initialEnvironmentId !== undefined) {
        const hit = pending.find(
          (p) => p.environment.id === initialEnvironmentId && p.current_user_can_approve,
        );
        if (hit) return [hit.environment.id];
      }
      return pending.filter((p) => p.current_user_can_approve).map((p) => p.environment.id);
    }),
  );
  const pickedSet = $derived(new Set(picked));
  let comment = $state('');
  let typed = $state('');
  let busy = $state(false);

  const chosen = $derived(pending.filter((p) => p.current_user_can_approve && pickedSet.has(p.environment.id)));
  const production = $derived(chosen.some((p) => p.production));
  const typedOk = $derived(!production || typed.trim() === run.name);
  const done = $derived(jobs.filter((j) => j.status === 'completed'));
  const passed = $derived(done.filter((j) => j.conclusion === 'success' || j.conclusion === 'skipped').length);
  const names = $derived(chosen.map((p) => p.environment.name).join(', '));
  const can = $derived(canAnswer && !busy && chosen.length > 0);

  async function answer(state: 'approved' | 'rejected'): Promise<void> {
    if (!can || (state === 'approved' && !typedOk)) return;
    // Polls continue during confirmation. An empty environment_ids array
    // means all eligible environments at the daemon, so never recompute it
    // from a selection that has changed under the prompt.
    const target = () => JSON.stringify([conn.id, run.repo, run.id, run.run_attempt, run.name, production,
      chosen.map((p) => [p.environment.id, p.environment.name])]);
    const before = target();
    const environment_ids = chosen.map((p) => p.environment.id);
    const where = `${runLabel(run)} in ${run.repo}`;
    const ok = await confirmer.ask(
      state === 'approved'
        ? `${where} deploys to ${names}. ${sentAs(conn)}`
        : `${where} will not deploy to ${names}; GitHub fails the waiting jobs. ${sentAs(conn)}`,
      state === 'approved' ? { title: `Approve ${names}?`, confirmLabel: 'Approve and deploy', danger: production } : { title: `Reject ${names}?`, confirmLabel: 'Reject', danger: true },
    );
    if (!ok || !can || before !== target() || (state === 'approved' && !typedOk)) return;
    busy = true;
    const res = await sendGhaAction(
      conn,
      { action: 'review', repo: run.repo, run_id: run.id, state, environment_ids, comment: comment.trim(), confirm_name: run.name },
      state === 'approved' ? 'Approval sent' : 'Rejection sent',
      state === 'approved' ? 'Couldn’t approve' : 'Couldn’t reject',
    );
    busy = false;
    if (res) ondone(res);
  }
  const toggle = (id: number, on: boolean) => (picked = on ? [...picked.filter((x) => x !== id), id] : picked.filter((x) => x !== id));
</script>

<Modal title={!canAnswer ? 'Waiting for approval' : production ? 'Approve to production' : 'Review deployments'} width={560} bottom dismissable={!busy} {onclose}>
  <div class="body" data-testid="gha-review">
    {#if pending.length === 0}
      <p class="lead">{runLabel(run)} is no longer waiting for a review.</p>
    {:else}
      <p class="lead"><strong>{runLabel(run)}</strong> waits for a review before it deploys.{#if canAnswer}{' '}{sentAs(conn)}{/if}</p>
      <dl class="what">
        <dt>Run</dt>
        <dd>{run.display_title}</dd>
        <dt>Branch</dt>
        <dd class="mono" dir="ltr">{refText(run)}</dd>
        {#if run.head_commit}<dt>Commit</dt><dd dir="auto">{run.head_commit.message.split('\n')[0]}</dd>{/if}
        {#if run.actor}<dt>Started by</dt><dd>{run.actor.login} · {run.event}</dd>{/if}
        <dt>Before this step</dt>
        <dd>{passed} of {jobs.length} jobs passed{done.length < jobs.length ? ` · ${jobs.length - done.length} not finished` : ''}</dd>
        <dt>Repository</dt>
        <dd class="mono" dir="ltr">{run.repo}</dd>
      </dl>

      <fieldset class="envs">
        <legend>Environments</legend>
        {#each pending as p (p.environment.id)}
          <label class="env" class:prod={p.production}>
            <input type="checkbox" checked={p.current_user_can_approve && pickedSet.has(p.environment.id)} disabled={!canAnswer || busy || !p.current_user_can_approve} onchange={(e) => toggle(p.environment.id, e.currentTarget.checked)} />
            <span class="env-name">{p.environment.name}{p.production && p.environment.name.toLowerCase() !== 'production' ? ' · production' : ''}</span>
            <span class="hint">{p.current_user_can_approve ? (p.reviewers.length ? `Reviewers: ${p.reviewers.map((r) => r.name).join(', ')}` : '') : 'Your account can’t approve this one'}</span>
          </label>
        {/each}
      </fieldset>

      {#if !canAnswer}
        <p class="note" data-testid="gha-review-readonly">You can’t answer: approving needs edit access to CI/CD in Otto.</p>
      {:else}
        <div class="field">
          <label for="{uid}-c">Comment</label>
          <textarea id="{uid}-c" class="input" rows="2" dir="auto" bind:value={comment} disabled={busy} placeholder="Shown on GitHub with your answer"></textarea>
        </div>
        {#if production}
          <div class="field gate">
            <label for="{uid}-t">Type <strong class="mono">{run.name}</strong> to approve a production deployment</label>
            <input id="{uid}-t" class="input mono" dir="auto" bind:value={typed} autocomplete="off" disabled={busy} data-testid="gha-review-typed" />
          </div>
        {/if}
      {/if}
    {/if}
  </div>
  {#snippet footer()}
    {#if canAnswer && pending.length}
      <button type="button" class="btn danger" disabled={!can} onclick={() => void answer('rejected')} data-testid="gha-review-reject">Reject…</button>
      <span class="spacer"></span>
      <button type="button" class="btn" disabled={busy} onclick={onclose}>Later</button>
      <button type="button" class="btn primary" disabled={!can || !typedOk} onclick={() => void answer('approved')} data-testid="gha-review-approve">{busy ? 'Sending…' : 'Approve…'}</button>
    {:else}
      <span class="spacer"></span>
      <button type="button" class="btn" onclick={onclose}>Close</button>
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
    line-height: 1.5;
  }
  .what {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 4px 12px;
    margin: 0;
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
  .envs {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 6px 10px;
    margin: 0;
  }
  .envs legend {
    font-size: var(--fs-s);
    color: var(--text-dim);
    padding: 0 4px;
  }
  .env {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 8px;
    min-block-size: 32px;
  }
  .env.prod .env-name {
    color: var(--danger);
    font-weight: 600;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .gate {
    padding: 8px 10px;
    border-radius: var(--radius-s);
    background: var(--danger-soft);
  }
  .hint,
  .note {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .spacer {
    flex: 1;
  }
  .mono {
    font-family: var(--font-mono);
  }
  @media (pointer: coarse) {
    .env,
    .body :global(.input) {
      min-block-size: 44px;
    }
  }
</style>
