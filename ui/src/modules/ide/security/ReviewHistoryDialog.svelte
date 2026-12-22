<script module lang="ts">
  // A quick return can put the previous success toast on top of history on
  // a phone. Retire just our own feedback when the next dialog opens.
  let lastConfirmation: number | undefined;
</script>

<script lang="ts">
  import { formatDateTime } from '../../../lib/intlCache';
  import { onMount } from 'svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { api } from '../../../lib/api/client';
  import { router } from '../../../lib/router.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import ReviewTrailLinks from './ReviewTrailLinks.svelte';
  import ReviewTaskPanel from './ReviewTaskPanel.svelte';
  import { taskPath } from './reviewTaskModel';
  import type { ReviewTaskView } from '../../../lib/api/types';
  import { outcomeLabel } from './reviewOutcome';
  import type { FindingDecision, ReviewHistory, ReviewOutcome, SecurityManageAction } from '../../../lib/api/types';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { toasts } from '../../../lib/toast.svelte';

  let { base, scanId, fingerprint, title, onchanged, onclose, initialTask, taskProject, projectId, remember }: {
    base: string;
    scanId: string;
    fingerprint: string;
    title: string;
    initialTask?: ReviewTaskView;
    taskProject?: string;
    projectId?: string;
    remember?: () => () => void;
    onchanged: () => Promise<void>;
    onclose: () => void;
  } = $props();

  let log = $state.raw<ReviewHistory | null>(null);
  let saving = $state(false);
  let loading = $state(true);
  let error = $state('');
  let saveError = $state('');
  let reason = $state('');
  let date = $state('');
  let showTask = $state(false);
  let assigning = $state(false);
  let taskBusy = $state(false);
  let taskDirty = $state(false);
  let leaving = false;
  async function mayLeave() {
    if (leaving) return true;
    if (taskBusy || saving) return false;
    if (!taskDirty && !(editing && (date || reason))) return true;
    return confirmer.ask('Discard unsaved changes to this review?', { title: 'Discard changes?', confirmLabel: 'Discard', danger: true });
  }
  async function closeReview() {
    if (!await mayLeave()) return false;
    leaving = true;
    return true;
  }
  let editing = $state(false);
  let choice = $state<Exclude<ReviewOutcome, 'open'>>('deferred');
  const stop = new AbortController();
  const labels = { occurrence: 'Matching occurrence', report: 'This report only', project: 'Project suppression' };
  const time = (iso: string) => formatDateTime(iso, { dateStyle: 'medium', timeStyle: 'short' });
  const decisionLabel = (value: FindingDecision | null) => {
    if (!value || value.state === 'reopen') return 'Open';
    if (value.state === 'in_progress') return `In progress · ${value.repo_id} #${value.number}`;
    return value.false_positive ? 'False positive' : 'Not relevant';
  };
  const bytes = $derived(new TextEncoder().encode(reason.trim()).length);
  const needsReason = $derived(choice !== 'confirmed');
  const invalid = $derived((needsReason && (!bytes || bytes > 800)) || (choice === 'deferred' && !date));
  function begin(next: typeof choice) {
    choice = next;
    editing = true;
  }
  const tomorrow = new Date();
  tomorrow.setDate(tomorrow.getDate() + 1);
  const earliest = [tomorrow.getFullYear(), tomorrow.getMonth() + 1, tomorrow.getDate()].map(n => String(n).padStart(2, '0')).join('-');

  async function read(before?: number) {
    error = '';
    loading = true;
    try {
      const query = new URLSearchParams({ fingerprint });
      if (before) query.set('before', String(before));
      const page = await api.get<ReviewHistory>(`${base}/scans/${encodeURIComponent(scanId)}/review-history?${query}`, stop.signal);
      if (stop.signal.aborted) return;
      // A page of older events must never advance the writer's expected state.
      log = log && before ? { ...log, events: [...log.events, ...page.events], next_before: page.next_before } : page;
      if (!before) saveError = '';
    } catch (e) {
      if (!stop.signal.aborted) error = loadErrorText(e);
    } finally { loading = false; }
  }
  onMount(() => {
    if (lastConfirmation !== undefined) toasts.dismiss(lastConfirmation);
    lastConfirmation = undefined;
    void read();
    const unguard = router.guard(mayLeave);
    return () => { unguard(); stop.abort(); };
  });

  async function save() {
    if (!log || saving || loading || saveError || assigning || taskBusy) return;
    const old = log.current;
    const until = new Date(`${date}T00:00:00`);
    const clear = !old && !editing && log.outcome === 'confirmed';
    if (!old && !clear && (!editing || invalid || (choice === 'deferred' && !(until.getTime() > Date.now())))) return;
    const command: SecurityManageAction = {
      action: 'review_finding', scan_id: scanId, fingerprint,
      ...(old ? { previous: old, decision: { state: 'reopen' as const } } : {
        outcome: clear ? 'open' as const : choice, expected_event: log.latest_event,
        ...(choice === 'deferred' && !clear ? { expires_at: until.toISOString() } : {}),
        decision: clear || choice === 'confirmed' ? { state: 'reopen' as const } :
          { state: 'not_relevant' as const, reason: reason.trim() },
      }),
    };
    saving = true;
    try {
      await api.post(`${base}/manage`, command);
    } catch (e) {
      saveError = loadErrorText(e);
      return;
    } finally { saving = false; }
    if (stop.signal.aborted) return;
    lastConfirmation = toasts.success(old ? 'Finding restored' : clear ? 'Confirmation cleared' : choice === 'deferred' ? 'Review date saved' : 'Decision saved');
    leaving = true;
    onclose();
    await onchanged();
  }
</script>

<Modal title="Review history" width={590} {onclose} dismissable={!saving && !taskBusy} onbeforeclose={closeReview}>
  <div class="review-log">
    {#if taskProject}<p>Project <bdi>{taskProject}</bdi> · Report <bdi>{scanId}</bdi></p>{/if}
    <strong dir="auto">{title}</strong>
    {#if initialTask || showTask}
      <ReviewTaskPanel path={taskPath(base, scanId, fingerprint)} initial={initialTask}
        bind:edit={assigning} bind:busy={taskBusy} bind:dirty={taskDirty} disabled={editing || saving} />
    {:else if !editing}
      <button class="btn small" type="button" disabled={saving} onclick={() => showTask = true}>Review task…</button>
    {/if}
    <LoadState what="review history" {loading} {error} empty={!log} variant="compact"
      onretry={() => void read(log?.next_before ?? undefined)}>
      {#if log}
        <div class="current">
          <strong>{outcomeLabel(log.outcome) || decisionLabel(log.current)}</strong>
          {#if log.current?.state === 'not_relevant'}<p dir="auto">{log.current.reason}</p>{/if}
          {#if projectId && remember && !editing && !assigning && !taskDirty}
            {#key log.current?.state === 'in_progress' ? JSON.stringify([log.current.repo_id, log.current.number]) : ''}
              <ReviewTrailLinks {projectId} {scanId} {fingerprint} {remember}
                pr={log.current?.state === 'in_progress' ? log.current : undefined}
                disabled={saving || loading || taskBusy} />
            {/key}
          {/if}
          {#if saveError}
            <LoadState what="the current decision" error={saveError} empty variant="compact" {loading} onretry={() => void read()} />
          {:else if log.current}
            {#if log.current.state === 'in_progress'}<p>Restoring this finding won’t change the pull request.</p>{/if}
            <button type="button" class="btn small" disabled={loading || saving || assigning || taskBusy} onclick={() => void save()}>Restore finding</button>
          {:else if !editing}
            <div class="choices">
              {#if log.outcome === 'confirmed'}
                <button type="button" class="btn small" disabled={loading || saving || assigning || taskBusy} onclick={() => void save()}>Clear confirmation</button>
              {/if}
              <button type="button" class="btn small" disabled={loading || saving || assigning || taskBusy} onclick={() => begin(log?.outcome === 'confirmed' ? 'accepted_risk' : 'confirmed')}>Record decision…</button>
              <button type="button" class="btn small" disabled={loading || saving || assigning || taskBusy} onclick={() => begin('deferred')}>Set review date…</button>
            </div>
          {:else}
            <form onsubmit={e => { e.preventDefault(); void save(); }}>
              <label>Decision<select bind:value={choice} disabled={saving}>
                {#if log.outcome !== 'confirmed'}<option value="confirmed">Confirmed</option>{/if}
                <option value="deferred">Deferred</option>
                <option value="accepted_risk">Accepted risk</option>
                <option value="duplicate">Duplicate</option>
              </select></label>
              {#if choice === 'deferred'}
                <label>Review again on<input type="date" required min={earliest} bind:value={date} disabled={saving} /></label>
                <p>Hidden until midnight at the start of that day in your local time.</p>
              {:else if choice === 'confirmed'}
                <p>This finding stays open and counts toward open work in CI.</p>
              {:else if choice === 'duplicate'}
                <p>Identify the original item in your reason. This copy leaves the open queue.</p>
              {:else}
                <p>This item leaves the open queue until restored. Accepting risk does not mark the report incorrect.</p>
              {/if}
              {#if needsReason}
                <label>Reason<textarea dir="auto" class="grow" style:--min-rows={3} required bind:value={reason} disabled={saving}></textarea></label>
                <p>Reasons are visible to project reviewers and can appear in exports. Omit private data.</p>
                {#if bytes > 800}<p class="invalid" use:announceShown={{ text: 'Shorten the reason to 800 bytes or fewer.', assertive: true }}>Shorten the reason to 800 bytes or fewer.</p>{/if}
              {/if}
              <button class="btn primary" type="submit" disabled={invalid || saving || loading}>{choice === 'deferred' ? 'Save review date' : 'Save decision'}</button>
            </form>
          {/if}
        </div>
        {#if !log.events.length}
          {#if log.current?.state === 'not_relevant'}
            <p>Scope · Project suppression (recorded before occurrence history; keeps its original project scope until restored).</p>
          {/if}
          <p>No recorded changes. Decisions made before history was enabled may have no entry.</p>
        {:else}
          <ol aria-label="Decision changes">
            {#each log.events as event (event.id)}
              <li>
                <strong>{outcomeLabel(event.previous_outcome) || decisionLabel(event.previous)} → {outcomeLabel(event.outcome) || decisionLabel(event.decision)}</strong>
                {#if event.decision.state === 'not_relevant'}<p dir="auto">{event.decision.reason}</p>{/if}
                {#if event.previous?.state === 'not_relevant'}<p>Previous reason · <bdi>{event.previous.reason}</bdi></p>{/if}
                <p><bdi title={event.actor_id ?? undefined}>{event.expired ? 'Review date reached' : event.actor_id ? event.actor_id === auth.me?.id ? 'You' : `Reviewer ${event.actor_id}` : 'Reviewer unavailable'}</bdi> · <time datetime={event.created_at}>{time(event.created_at)}</time></p>
                {#if event.expires_at}<p>Review date · {time(event.expires_at)}</p>{/if}
                <p>{labels[event.scope]}{#if event.scan_id && event.scan_id !== scanId} · Report <bdi>{event.scan_id}</bdi>{/if}</p>
              </li>
            {/each}
          </ol>
          {#if log.next_before}
            <button class="btn small" type="button" disabled={loading || saving || assigning || taskBusy} onclick={() => void read(log?.next_before ?? undefined)}>Load older changes</button>
          {/if}
        {/if}
      {/if}
    </LoadState>
  </div>
</Modal>

<style>
  .review-log, .current, form, label { display: grid; gap: var(--sp-2); grid-template-columns: minmax(0, 1fr); }
  .review-log { font-size: var(--fs-s); overflow-wrap: anywhere; line-height: 1.5; }
  .current { padding: var(--sp-3); background: var(--accent-soft); border-radius: var(--radius-m); }
  button { justify-self: start; }
  p, ol { margin: 0; color: var(--text-dim); }
  ol { padding: 0; list-style: none; }
  li { color: var(--text); padding-block: var(--sp-3); border-block-start: 1px solid var(--separator); }
  .invalid { color: var(--danger); }
  .choices { display: flex; gap: var(--sp-2); flex-wrap: wrap; }
  input, select, textarea { min-inline-size: 0; inline-size: 100%; }
</style>
