<script lang="ts">
  import { formatDateTime } from '../../../lib/intlCache';
  import { onMount, tick } from 'svelte';
  import { api, ApiError } from '../../../lib/api/client';
  import type { ReviewTaskUpdate, ReviewTaskView } from '../../../lib/api/types';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { now } from '../../../lib/stores/now.svelte';
  import { activeSnooze, taskDraft, taskUpdate } from './reviewTaskModel';

  let { path, initial, disabled, edit = $bindable(false), busy = $bindable(false), dirty = $bindable(false) }: {
    path: string;
    disabled: boolean;
    initial?: ReviewTaskView;
    edit: boolean;
    busy: boolean;
    dirty: boolean;
  } = $props();

  let view = $state.raw<ReviewTaskView>();
  let loading = $state(true);
  let error = $state('');
  let fault = $state('');
  let stale = $state(false);
  let message = $state('');
  let draft = $state(taskDraft(null, ''));
  // WebKit keeps a partially edited native date field invalid after
  // clearing its value. Remount the controls only on explicit reset.
  let cleared = $state(0);
  let start = $state.raw(taskDraft(null, ''));
  let name = $state<HTMLInputElement>();
  let change = $state<HTMLButtonElement>();
  const stop = new AbortController();
  const owner = $derived(auth.me?.username ?? '');
  const task = $derived(view?.task ?? null);
  const snoozed = $derived(task?.snoozed_until && activeSnooze(task, now()));
  const overdue = $derived(task?.due_at && Date.parse(task.due_at) <= now());
  const update = $derived(taskUpdate(draft, task, Date.now()));
  const display = (iso: string) => formatDateTime(iso, { dateStyle: 'medium', timeStyle: 'short' });
  $effect(() => { dirty = edit && (draft.assignee !== start.assignee || draft.due !== start.due ||
    draft.snooze !== start.snooze || draft.reason !== start.reason); });

  function reset(data: ReviewTaskView) {
    view = data;
    error = fault = '';
    stale = edit = loading = false;
  }
  async function load() {
    loading = true;
    error = '';
    try {
      const latest = await api.get<ReviewTaskView>(path, stop.signal);
      if (!stop.signal.aborted) reset(latest);
    } catch (e) {
      if (!stop.signal.aborted) error = loadErrorText(e);
    } finally { loading = false; }
  }
  onMount(() => {
    if (initial) reset(initial);
    else void load();
    return () => stop.abort();
  });
  async function begin() {
    start = taskDraft(task, owner);
    draft = { ...start };
    edit = true;
    message = fault = '';
    await tick();
    name?.focus();
  }
  async function cancel() {
    if (busy) return;
    if (dirty && !await confirmer.ask('Discard your unsaved assignment changes?', { title: 'Discard changes?', confirmLabel: 'Discard', danger: true })) return;
    edit = false;
    fault = '';
    await tick();
    change?.focus();
  }
  async function save(clear = false) {
    if (disabled || busy || !view?.can_edit || stale || loading || stop.signal.aborted) return;
    const payload: ReviewTaskUpdate | string = clear ? { expected_id: task?.id ?? null, assignee: null } :
      taskUpdate(draft, task, Date.now());
    if (typeof payload === 'string') { fault = payload; return; }
    busy = true;
    fault = message = '';
    try {
      const person = payload.assignee;
      if (clear || person !== owner || task && task.assignee !== owner) {
        const body = clear
          ? `Remove ${task?.assignee} and clear the due date, reminder and handoff note? The review decision stays unchanged.`
          : `Assign this review to ${person}${task && task.assignee !== person ? ' instead of ' + task.assignee : ''}? Project reviewers can see the assignment, dates and note. ${payload.due_at ? 'Otto will notify the assignee when overdue.' : 'No reminder is scheduled.'}`;
        const yes = await confirmer.ask(body, { title: clear ? 'Remove assignment?' : 'Confirm assignment', confirmLabel: clear ? 'Remove' : 'Assign', danger: clear });
        if (!yes || stop.signal.aborted) return;
      }
      const saved = await api.put<ReviewTaskView>(path, payload);
      if (stop.signal.aborted) return;
      reset(saved);
      message = clear ? 'Assignment removed.' : 'Assignment saved.';
      busy = false;
      await tick();
      change?.focus();
    } catch (e) {
      stale = e instanceof ApiError && e.status === 409;
      fault = stale ? 'The assignment changed. Refresh before making another edit.' : loadErrorText(e);
    } finally { busy = false; }
  }
</script>

<section aria-label="Review task">
  <LoadState what="review task" variant="compact" {loading} {error} empty={!view} onretry={() => void load()}>
    {#if view}
      {#if edit}
        <form onsubmit={e => { e.preventDefault(); void save(); }}>
          <label>Assignee<input class="input" dir="auto" required autocomplete="off" bind:this={name} bind:value={draft.assignee} disabled={disabled || busy || stale} /></label>
          <p>Enter the exact username of an active Otto user who has Agents Edit and can already open this saved report. Project reviewers can see this assignment and note. Leave out private data.</p>
          {#key cleared}
          <div class="dates">
            <label>Due at<input class="input" type="datetime-local" bind:value={draft.due} disabled={disabled || busy || stale} /></label>
            <label>Snooze until<input class="input" type="datetime-local" bind:value={draft.snooze} disabled={disabled || busy || stale} /></label>
          </div>
          {/key}
          {#if draft.due || draft.snooze}
            <div class="actions">
              {#if draft.due}<button type="button" class="btn small" disabled={disabled || busy || stale} onclick={() => { draft.due = ''; draft.snooze = ''; cleared++; }}>Clear dates</button>{/if}
              {#if draft.snooze}<button type="button" class="btn small" disabled={disabled || busy || stale} onclick={() => { draft.snooze = ''; cleared++; }}>Clear snooze</button>{/if}
            </div>
          {/if}
          <p>Times are local. Snoozing delays the reminder and keeps the review open.</p>
          <label>Handoff note<textarea class="grow input" dir="auto" style:--min-rows={3} bind:value={draft.reason} disabled={disabled || busy || stale}></textarea></label>
          <div class="actions">
            <button type="submit" class="btn primary" disabled={disabled || busy || stale || typeof update === 'string' || (!!task && !dirty)}>Save assignment</button>
            <button class="btn small" type="button" disabled={busy} onclick={cancel}>Cancel</button>
          </div>
        </form>
      {:else}
        {#if task}
          <strong>Assigned to <bdi>{task.assignee}</bdi></strong>
          {#if task.due_at}<p>{overdue ? 'Overdue since' : 'Due'} {display(task.due_at)}</p>{/if}
          {#if snoozed}<p>Reminder snoozed until {display(snoozed)}</p>{/if}
          {#if task.reason}<p class="note" dir="auto">{task.reason}</p>{/if}
        {:else}
          <strong>Unassigned</strong>
        {/if}
        {#if view.can_edit && !stale}
          <div class="actions">
            <button type="button" class="btn small" disabled={disabled || busy} bind:this={change} onclick={begin}>{task ? 'Edit assignment' : 'Assign reviewer'}</button>
            {#if task}<button type="button" class="btn small" disabled={disabled || busy} onclick={() => save(true)}>Remove assignment…</button>{/if}
          </div>
        {/if}
      {/if}
    {/if}
  </LoadState>
  <span role="status" class:problem={!!fault || edit && typeof update === 'string'}>{fault || (edit && typeof update === 'string' ? update : message)}</span>
  {#if stale && !error}
    <button type="button" class="btn small" disabled={loading} onclick={() => load()}>{dirty ? 'Discard draft and refresh' : 'Refresh assignment'}</button>
  {/if}
</section>

<style>
  section, form, label { display: grid; gap: var(--sp-2); grid-template-columns: minmax(0, 1fr); }
  section { border-block-end: 1px solid var(--separator); padding-block: var(--sp-2); overflow-wrap: anywhere; }
  p { margin: 0; color: var(--text-dim); }
  .actions { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); }
  .dates { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 210px), 1fr)); gap: var(--sp-2); }
  input, textarea { box-sizing: border-box; inline-size: 100%; min-inline-size: 0; }
  .note { white-space: pre-wrap; user-select: text; }
  .problem { color: var(--danger); }
  button { justify-self: start; }
  span:empty { display: none; }
</style>
