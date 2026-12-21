<script lang="ts">
  // "Try on controller (Replay)…" (design §4 layer 3, decisions 6c and 8):
  // pick the build to replay against (the IDE: the job whose last build
  // checked out the project's remote; asked when none or several), or edit
  // the build's own script (the Jenkins page), then review before anything is
  // sent: controller (prod badge), job, base build, who runs and sees it, the
  // steps of the edited script that reach outside (deploy / publish /
  // credentials / input) and the diff against the script that build ran. A
  // prod controller then asks for the typed job name (confirmProd, as Build
  // does). The daemon refuses an agent session's credential and a script the
  // controller's linter rejects. Lives in lib/ because the IDE's editor ⋯
  // opens it too.
  import Modal from '../components/Modal.svelte';
  import EnvBadge from '../components/EnvBadge.svelte';
  import LoadState from '../components/LoadState.svelte';
  import Icon from '../components/Icon.svelte';
  import { confirmProd, isProdEnv } from '../confirmProd';
  import { loadErrorText } from '../loadError';
  import { toastError } from '../toastError';
  import { api } from '../api/client';
  import { jenkinsApi } from '../api/jenkins';
  import type { JenkinsController, JenkinsReplayPreview, JenkinsReplayStarted, JenkinsReplayTargets } from '../api/types';
  import { announceShown } from '../announce.svelte';
  import { diffCounts, jobLabel, markerTitle, replayAudience, replayDiff } from './replayModel';

  export interface ReplayStartedResult extends JenkinsReplayStarted {
    next_build_number?: number;
    replay_base?: number;
  }

  interface Props {
    controller: JenkinsController;
    /** The edited script (an IDE buffer); null: edit the base build's script here. */
    script: string | null;
    /** The build to replay (the Jenkins page). Absent: chosen from the controller's jobs. */
    job?: string;
    number?: number;
    /** The project's git remote and branch (the IDE), for the default job. */
    remote?: string | null;
    branch?: string | null;
    /** Where the edited script comes from ("Jenkinsfile (unsaved)"). */
    source?: string;
    onclose: () => void;
    onstarted: (job: string, started: ReplayStartedResult) => void;
  }
  let { controller, script, job, number, remote = null, branch = null, source, onclose, onstarted }: Props = $props();

  type Phase = 'pick' | 'edit' | 'review';
  // svelte-ignore state_referenced_locally
  const start: Phase = script === null ? 'edit' : job ? 'review' : 'pick';
  let phase = $state<Phase>(start);
  let targets = $state.raw<JenkinsReplayTargets | null>(null);
  // svelte-ignore state_referenced_locally
  let chosen = $state<string>(job ?? '');
  let pickError = $state('');
  let pickLoading = $state(false);
  let basePreview = $state.raw<JenkinsReplayPreview | null>(null);
  let baseError = $state('');
  let baseLoading = $state(false);
  let reviewPreview = $state.raw<JenkinsReplayPreview | null>(null);
  let reviewError = $state('');
  let reviewLoading = $state(false);
  // svelte-ignore state_referenced_locally
  let edited = $state(script ?? '');
  let sending = $state(false);
  let targetsSeq = 0;
  let baseSeq = 0;
  let reviewSeq = 0;

  const prod = $derived(isProdEnv(controller.environment));
  const base = $derived(job ? (number ?? 0) : (targets?.jobs.find((j) => j.job === chosen)?.last_build ?? 0));
  const rows = $derived(reviewPreview ? replayDiff(reviewPreview.base_script, edited) : []);
  const counts = $derived(diffCounts(rows));
  const blocked = $derived(
    !reviewPreview
      ? 'Reading the build’s script…'
      : !reviewPreview.can_replay
        ? (reviewPreview.reason ?? 'Replay is not allowed')
        : reviewPreview.lint_errors.length
          ? 'The controller’s linter refuses this script'
          : '',
  );
  const phaseError = $derived(phase === 'pick' ? pickError : phase === 'edit' ? baseError : reviewError);
  const phaseLoading = $derived(phase === 'pick' ? pickLoading : phase === 'edit' ? baseLoading : reviewLoading);

  async function loadTargets(): Promise<void> {
    const my = ++targetsSeq;
    pickLoading = true;
    pickError = '';
    try {
      const t = await jenkinsApi.replayTargets(controller.id, remote ?? undefined, branch ?? undefined);
      if (my !== targetsSeq) return;
      targets = t;
      chosen = t.default ?? t.jobs[0]?.job ?? '';
      if (t.default) void review();
    } catch (e) {
      if (my === targetsSeq) pickError = loadErrorText(e);
    } finally {
      if (my === targetsSeq) pickLoading = false;
    }
  }

  /** The base build's script (the Jenkins page edits it). Kept separately from review state. */
  async function loadBase(): Promise<void> {
    if (!job || number === undefined) return;
    const my = ++baseSeq;
    baseLoading = true;
    baseError = '';
    try {
      const p = await jenkinsApi.replayPreview(controller.id, job, number);
      if (my !== baseSeq) return;
      basePreview = p;
      if (!edited) edited = p.base_script;
    } catch (e) {
      if (my === baseSeq) baseError = loadErrorText(e);
    } finally {
      if (my === baseSeq) baseLoading = false;
    }
  }

  async function review(): Promise<void> {
    if (!chosen || !base) return;
    const my = ++reviewSeq;
    phase = 'review';
    reviewPreview = null;
    reviewLoading = true;
    reviewError = '';
    try {
      const p = await jenkinsApi.replayPreview(controller.id, chosen, base, edited);
      if (my !== reviewSeq) return;
      reviewPreview = p;
    } catch (e) {
      if (my === reviewSeq) reviewError = loadErrorText(e);
    } finally {
      if (my === reviewSeq) reviewLoading = false;
    }
  }

  function backFromReview(): void {
    reviewSeq++;
    reviewLoading = false;
    reviewError = '';
    phase = script === null ? 'edit' : 'pick';
  }

  if (start === 'pick') void loadTargets();
  else if (start === 'edit') void loadBase();
  else void review();

  async function replay(): Promise<void> {
    if (!reviewPreview || blocked || sending) return;
    const targetCtrl = controller;
    const targetJob = chosen;
    const targetBase = base;
    const what = `#${targetBase}’s script with ${counts.added} added and ${counts.removed} removed lines${reviewPreview.markers.length ? `; ${reviewPreview.markers.length} steps reach outside the build` : ''}.`;
    if (prod) {
      const ok = await confirmProd({ env: targetCtrl.environment, where: `${jobLabel(targetJob)} #${targetBase} on ${targetCtrl.name}`, verb: 'Replay', what, typed: jobLabel(targetJob), danger: true });
      if (!ok) return;
    }
    sending = true;
    try {
      // Return promptly once Jenkins accepts the replay; the console follows the build separately under a deadline.
      const started = await api.post<ReplayStartedResult>(
        `/jenkins/controllers/${encodeURIComponent(targetCtrl.id)}/replay`,
        { job: targetJob, number: targetBase, script: edited, confirm_name: targetJob, wait: false },
      );
      onstarted(targetJob, { ...started, replay_base: targetBase });
      onclose();
    } catch (e) {
      toastError(`Couldn’t replay ${targetJob} #${targetBase}`, e);
    } finally {
      sending = false;
    }
  }
</script>

<Modal title={phase === 'edit' ? `Replay ${jobLabel(job ?? '')} #${number}` : 'Try on controller (Replay)'} width={760} {onclose} dismissable={!sending}>
  <div class="rp" data-testid="jk-replay">
    {#if phaseError}
      <LoadState variant="panel" empty what="the Replay" error={phaseError} onretry={() => void (phase === 'pick' ? loadTargets() : phase === 'edit' ? loadBase() : review())} />
    {:else if phase === 'pick'}
      {#if pickLoading || !targets}
        <LoadState variant="panel" empty what="the jobs on {controller.name}" loading />
      {:else if targets.jobs.length === 0}
        <p class="note">No Pipeline job on {controller.name} has a build to replay against.</p>
      {:else}
        <p class="note" data-testid="jk-replay-why">{targets.why}</p>
        <label class="field">
          <span>Replay against the last build of</span>
          <select class="input" bind:value={chosen} data-testid="jk-replay-job">
            {#each targets.jobs as j (j.job)}
              <option value={j.job}>{jobLabel(j.job)}{j.branch ? ` (branch ${j.branch})` : ''} · #{j.last_build}{j.matches ? ' · builds this repository' : ''}</option>
            {/each}
          </select>
        </label>
      {/if}
    {:else if phase === 'edit'}
      {#if baseLoading || !basePreview}
        <LoadState variant="panel" empty what="#{number}’s script" loading />
      {:else if !basePreview.can_replay}
        <p class="refused" use:announceShown={{ text: basePreview.reason ?? '', assertive: true }} data-testid="jk-replay-refused"><Icon name="lock" size={13} /> {basePreview.reason}</p>
      {:else}
        <p class="note">Edit the script build #{number} ran. Nothing is sent until you review and confirm.</p>
        <textarea class="input mono script" dir="ltr" rows="18" spellcheck="false" aria-label="Pipeline script" bind:value={edited} data-testid="jk-replay-script"></textarea>
      {/if}
    {:else if reviewLoading || !reviewPreview}
      <LoadState variant="panel" empty what="the Replay of {chosen} #{base}" loading />
    {:else}
      <dl class="facts">
        <dt>Controller</dt><dd>{controller.name} <EnvBadge env={controller.environment} /></dd>
        <dt>Job</dt><dd class="mono" data-testid="jk-replay-target">{jobLabel(chosen)} #{base}</dd>
        {#if source}<dt>Script</dt><dd>{source}</dd>{/if}
      </dl>
      <p class="note">{replayAudience(chosen, controller.name, reviewPreview.user)}</p>
      {#if !reviewPreview.can_replay}
        <p class="refused" use:announceShown={{ text: reviewPreview.reason ?? '', assertive: true }} data-testid="jk-replay-refused"><Icon name="lock" size={13} /> {reviewPreview.reason}</p>
      {/if}
      {#if reviewPreview.lint_errors.length}
        <div class="refused" use:announceShown={{ text: 'The controller’s linter refuses this script', assertive: true }} data-testid="jk-replay-lint">
          <strong>The controller’s linter refuses this script — nothing can be replayed until it passes:</strong>
          <ul>{#each reviewPreview.lint_errors as e, i (i)}<li>{e.line ? `Line ${e.line}: ` : ''}{e.message}</li>{/each}</ul>
        </div>
      {/if}
      {#if reviewPreview.markers.length}
        <div class="markers" data-testid="jk-replay-markers">
          <strong><Icon name="warning" size={13} /> This script reaches outside the build. A Replay runs it with real agents and real credentials, so it may deploy. Otto’s scan found:</strong>
          <ul>
            {#each reviewPreview.markers as m, i (i)}
              <li data-kind={m.kind}><span class="m-what">{markerTitle(m)}</span> <code class="mono">{m.text}</code></li>
            {/each}
          </ul>
        </div>
      {:else}
        <p class="note" data-testid="jk-replay-nomarkers">Otto’s scan found no step that deploys, publishes, uses credentials or waits for a person.</p>
      {/if}
      <h3 class="sub">Changes from #{base}’s script {#if rows.length}<span class="count">+{counts.added} −{counts.removed}</span>{/if}</h3>
      {#if rows.length === 0}
        <p class="note" data-testid="jk-replay-nodiff">The script is the same as the one #{base} ran.</p>
      {:else}
        <div class="diff mono" data-testid="jk-replay-diff">
          {#each rows as r, i (i)}
            {#if r.kind === 'gap'}
              <div class="drow gap">⋯ {r.count} unchanged lines</div>
            {:else}
              <div class="drow {r.kind}"><span class="ln">{r.kind === 'add' ? '' : r.old}</span><span class="ln">{r.kind === 'del' ? '' : r.new}</span><span class="sign">{r.kind === 'add' ? '+' : r.kind === 'del' ? '−' : ' '}</span><span class="txt">{r.text}</span></div>
            {/if}
          {/each}
        </div>
      {/if}
      <p class="note">The scan is best-effort: it reads this script’s own steps, not library steps or the scripts it runs. A Replay runs with real agents and credentials either way.</p>
      {#if reviewPreview.loaded_scripts.length}
        <p class="note">Library scripts replayed unchanged: {reviewPreview.loaded_scripts.join(', ')}.</p>
      {/if}
    {/if}
  </div>
  {#snippet footer()}
    <span class="spacer"></span>
    {#if phase === 'review' && (script === null || !job)}
      <button type="button" class="btn" onclick={backFromReview} disabled={sending}>Back</button>
    {/if}
    <button type="button" class="btn" onclick={onclose} disabled={sending}>Cancel</button>
    {#if phase === 'review'}
      <!-- Red when it may deploy or runs on prod (the commit of a risky act, patterns.md §7). -->
      <button
        type="button"
        class={prod || reviewPreview?.markers.length ? 'btn danger-solid' : 'btn primary'}
        disabled={!!blocked || sending}
        title={blocked || undefined}
        onclick={() => void replay()}
        data-testid="jk-replay-go"
      >{sending ? 'Replaying…' : prod ? 'Replay…' : 'Replay'}</button>
    {:else}
      <button type="button" class="btn primary" disabled={phaseLoading || !chosen || (phase === 'edit' && !basePreview?.can_replay)} onclick={() => void review()} data-testid="jk-replay-review">Review…</button>
    {/if}
  {/snippet}
</Modal>

<style>
  .rp {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
  }
  .note {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.5;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-s);
  }
  .facts {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    gap: 4px 12px;
    margin: 0;
    font-size: var(--fs-s);
  }
  .facts dt {
    color: var(--text-dim);
  }
  .facts dd {
    margin: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .refused,
  .markers {
    margin: 0;
    padding: 8px 10px;
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
    line-height: 1.5;
  }
  .refused {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .markers {
    background: var(--warning-soft);
    color: var(--text);
  }
  .markers strong,
  .refused strong {
    display: flex;
    align-items: flex-start;
    gap: 6px;
  }
  .markers ul,
  .refused ul {
    margin: 6px 0 0;
    padding-inline-start: 18px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .m-what {
    font-weight: 600;
  }
  .markers code {
    font-size: var(--fs-xs);
    overflow-wrap: anywhere;
  }
  .sub {
    margin: 4px 0 0;
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .count {
    font-weight: 400;
    color: var(--text-dim);
    margin-inline-start: 6px;
  }
  .diff {
    max-height: 40vh;
    overflow: auto;
    border: 1px solid var(--separator);
    border-radius: var(--radius-s);
    font-size: var(--fs-xs);
    line-height: 1.55;
  }
  .drow {
    display: grid;
    grid-template-columns: 3.2em 3.2em 1.4em max-content;
    white-space: pre;
    min-width: max-content;
  }
  .drow.add {
    background: var(--success-soft);
  }
  .drow.del {
    background: var(--danger-soft);
  }
  .drow.gap {
    display: block;
    padding: 2px 8px;
    color: var(--text-dim);
  }
  .ln {
    color: var(--text-dim);
    text-align: end;
    padding-inline-end: 6px;
    user-select: none;
  }
  .sign {
    text-align: center;
    user-select: none;
  }
  .script {
    height: auto;
    min-height: 260px;
    max-height: 50vh;
    font-size: var(--fs-xs);
    padding-block: 6px;
    white-space: pre;
    overflow: auto;
  }
  .spacer {
    flex: 1;
  }
</style>
