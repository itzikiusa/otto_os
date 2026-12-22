<script lang="ts">
  import { getDateTimeFormat } from '../../lib/intlCache';
  import { untrack } from 'svelte';
  import Badge from '../../lib/components/Badge.svelte';
  // Per-session agent activity: collapsible Task Tracker + live trail with
  // stacked narrow-friendly filters (source, search + clear, Errors toggle,
  // filtered/total count), copyable commands & details, and file-row jump.
  import { ws } from '../../lib/stores/workspace.svelte';
  import { openFile } from '../../lib/stores/openfile.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { activity } from '../../lib/stores/activity.svelte';
  import { lsGet, lsSet } from '../../lib/storage';
  import { rel } from '../../lib/stores/now.svelte';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import type { TaskStatus, TrailEvent, TrailKind, TrailSource } from '../../lib/api/types';

  const ACTIVITY_TIME_FMT = getDateTimeFormat(undefined, {
    year: 'numeric',
    month: 'numeric',
    day: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
    second: '2-digit',
  });
  function formatActivityTime(ts: string): string {
    const d = new Date(ts);
    return Number.isNaN(d.getTime()) ? ts : ACTIVITY_TIME_FMT.format(d);
  }
  const LS_TASKS_FOLD = 'otto_activity_tasks_folded';
  let tasksFolded = $state(lsGet(LS_TASKS_FOLD) === '1');
  function toggleTasksFold(): void {
    tasksFolded = !tasksFolded;
    lsSet(LS_TASKS_FOLD, tasksFolded ? '1' : '0');
  }

  const session = $derived(ws.activeSession);
  const wsId = $derived(ws.currentId);
  const tasks = $derived(activity.tasks(session?.id ?? null));
  const trail = $derived(activity.trail(session?.id ?? null));

  const doneCount = $derived(tasks.filter((t) => t.status === 'completed').length);
  const progress = $derived(tasks.length ? Math.round((doneCount / tasks.length) * 100) : 0);
  const pendingNudges = $derived(tasks.filter((t) => t.nudge_pending).length);
  const errorCount = $derived(trail.filter((e) => e.level === 'error').length);
  const isCodex = $derived(session?.provider === 'codex');
  const canEdit = $derived(ws.myRole !== 'viewer' && session?.kind === 'agent');
  const sessionEnded = $derived(
    !!session && (ws.statusMap[session.id] ?? session.status) === 'exited',
  );

  // "+ Add task" inline form.
  // A tab switch keeps this inspector mounted. Keep unsent text and pending
  // requests with their own session until the inspector closes.
  interface Draft {
    addingTask: boolean; taskTitle: string; taskDesc: string; taskBusy: boolean;
    note: string; adding: boolean;
  }
  const drafts = new Map<string, Draft>();
  function draftFor(id: string): Draft {
    const previous = drafts.get(id);
    if (previous) return previous;
    const value = $state({ addingTask: false, taskTitle: '', taskDesc: '', taskBusy: false, note: '', adding: false });
    drafts.set(id, value);
    return value;
  }
  const draft = $derived(draftFor(session?.id ?? ''));
  let taskTitleEl = $state<HTMLInputElement | null>(null);

  function openAddTask(): void {
    tasksFolded = false;
    draft.addingTask = true;
    queueMicrotask(() => taskTitleEl?.focus());
  }
  function cancelAddTask(): void {
    draft.addingTask = false;
    draft.taskTitle = '';
    draft.taskDesc = '';
  }
  async function submitTask(): Promise<void> {
    const owner = draft;
    const { taskTitle, taskDesc } = owner;
    const title = taskTitle.trim();
    if (!title || !session || owner.taskBusy) return;
    owner.taskBusy = true;
    try {
      await activity.addTask(session.id, title, taskDesc.trim() || undefined);
      if (taskTitle === owner.taskTitle && taskDesc === owner.taskDesc) {
        owner.addingTask = false;
        owner.taskTitle = owner.taskDesc = '';
      }
    } catch (e) {
      toastError('Couldn’t add task', e);
    } finally {
      owner.taskBusy = false;
    }
  }
  function onTaskKeydown(e: KeyboardEvent): void {
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); void submitTask(); }
    else if (e.key === 'Escape') { e.preventDefault(); cancelAddTask(); }
  }

  // Filters: source + errors-only + free-text search.
  type SourceFilter = 'all' | 'agent' | 'user' | 'otto';
  let sourceFilter = $state<SourceFilter>('all');
  let errorsOnly = $state(false);
  let query = $state('');

  const filtered = $derived(
    [...trail]
      .reverse()
      .filter((e) => sourceFilter === 'all' || e.source === sourceFilter)
      .filter((e) => !errorsOnly || e.level === 'error')
      .filter((e) => {
        const q = query.trim().toLowerCase();
        return q === '' || e.summary.toLowerCase().includes(q);
      }),
  );
  const isFiltered = $derived(sourceFilter !== 'all' || errorsOnly || query.trim() !== '');

  $effect(() => {
    const sid = session?.id;
    const w = wsId;
    if (sid && w) return untrack(() => activity.watch(w, sid));
  });

  const loadError = $derived(session ? (activity.loadErrorBySession[session.id] ?? null) : null);
  const firstLoad = $derived(!!session && !!activity.loadingBySession[session.id] && tasks.length === 0 && trail.length === 0);

  let expanded = $state<Record<string, boolean>>({});
  const toggle = (id: string): void => { expanded[id] = !expanded[id]; };

  async function addNote(): Promise<void> {
    const owner = draft;
    const note = owner.note;
    const text = note.trim();
    if (!text || !session || !wsId || owner.adding) return;
    owner.adding = true;
    try {
      await activity.addNote(wsId, session.id, text);
      if (owner.note === note) owner.note = '';
    } catch (e) {
      toastError('Couldn’t add note', e);
    } finally {
      owner.adding = false;
    }
  }
  function onNoteKeydown(e: KeyboardEvent): void {
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); void addNote(); }
  }

  async function copyContent(text: string, label: string): Promise<void> {
    await copyWithToast(text, label);
  }

  /** Resolve a file path from a `file` trail event (detail.path or summary). */
  function trailFilePath(e: TrailEvent): string | null {
    if (e.kind !== 'file') return null;
    const d = e.detail as Record<string, unknown> | null | undefined;
    const raw =
      (typeof d?.path === 'string' && d.path.trim()) ||
      (typeof d?.file_path === 'string' && d.file_path.trim()) ||
      e.summary.replace(/^(read|wrote|edited|updated|created|deleted|modified)\s+/i, '').trim();
    if (!raw || raw.includes('\n')) return null;
    if (raw.startsWith('/')) return raw;
    const cwd = session?.cwd?.replace(/\/+$/, '');
    return cwd ? `${cwd}/${raw.replace(/^\.\//, '')}` : null;
  }

  const KIND_ICON: Record<TrailKind, IconName> = {
    session: 'play', prompt: 'comment', skill: 'zap', command: 'command',
    tool: 'box', file: 'file', web: 'globe', task: 'check', note: 'note', other: 'dot',
  };
  const TASK_ICON: Record<TaskStatus, IconName> = { pending: 'clock', in_progress: 'play', completed: 'check', blocked: 'warning', cancelled: 'x' };
  const TASK_LABEL: Record<TaskStatus, string> = { pending: 'Pending', in_progress: 'In progress', completed: 'Completed', blocked: 'Blocked', cancelled: 'Canceled' };
  const trailWin = new ListWindow('li.trail-row', { selfScroll: true, min: 100, rowH: 40 });
  const trailRange = $derived(trailWin.range(filtered.length));
  let trailEl = $state<HTMLUListElement | null>(null);
  $effect(() => trailWin.findRows(() => trailEl, () => filtered, (e) => e.summary));

  const SOURCE_TABS: { id: SourceFilter; label: string }[] = [
    { id: 'all', label: 'All' },
    { id: 'agent', label: 'Agent' },
    { id: 'user', label: 'You' },
    { id: 'otto', label: 'Otto' },
  ];
  const sourceLabel = (s: TrailSource): string => (s === 'user' ? 'you' : s === 'otto' ? 'otto' : 'agent');
  function pretty(detail: unknown): string {
    try { return JSON.stringify(detail, null, 2); }
    catch { return String(detail); }
  }
</script>

{#if !session}
  <EmptyState
    icon="zap"
    title="No session selected"
    body="Open or focus an agent session to follow its live trail and task tracker."
  />
{:else}
  <div class="activity">
    {#if firstLoad}
      <div class="load-state"><LoadState what="this session’s activity" loading empty rows={6} /></div>
    {:else}
    {#if loadError}
      <div class="load-state">
        <LoadState
          what="this session’s activity"
          variant="compact"
          error={loadError}
          empty={tasks.length === 0 && trail.length === 0}
          onretry={() => session && wsId && void activity.load(wsId, session.id, true)}
        />
      </div>
    {/if}

    <!-- Collapsible Task tracker ------------------------------------------- -->
    <section class="section">
      <div class="section-title">
        <button
          type="button"
          class="fold-btn"
          aria-expanded={!tasksFolded}
          onclick={toggleTasksFold}
          title={tasksFolded ? 'Expand task tracker' : 'Collapse task tracker'}
        >
          <Icon name={tasksFolded ? 'chevronRight' : 'chevronDown'} size={12} />
          <span>Task tracker</span>
        </button>
        <span class="title-right">
          {#if pendingNudges > 0}
            <span class="count nudge" title="Waiting to be handed to the agent (delivered when idle, or after 120 s)">
              {pendingNudges} queued
            </span>
          {/if}
          {#if tasks.length > 0}<span class="count" data-testid="task-count">{doneCount}/{tasks.length}</span>{/if}
          {#if canEdit && !draft.addingTask}
            <button
              type="button"
              class="add-task-btn"
              onclick={openAddTask}
              title={sessionEnded ? 'The session has exited — the task is kept and handed over on resume' : 'Push a task to this agent'}
              data-testid="add-task-btn"
            >
              <Icon name="plus" size={12} /> Add
            </button>
          {/if}
        </span>
      </div>

      {#if tasks.length > 0}
        <div class="progress-track" aria-hidden="true">
          <div class="progress-fill" style="width:{progress}%"></div>
        </div>
      {/if}

      {#if !tasksFolded}
        {#if draft.addingTask}
          <form class="task-add" onsubmit={(e) => { e.preventDefault(); void submitTask(); }} data-testid="add-task-form">
            <input dir="auto"
              class="task-input"
              placeholder="Task title — the agent adds it to its list"
              bind:value={draft.taskTitle}
              bind:this={taskTitleEl}
              onkeydown={onTaskKeydown}
              spellcheck="false"
              aria-label="Task title"
            />
            <textarea dir="auto"
              class="grow task-input desc"
              placeholder="Details (optional)"
              bind:value={draft.taskDesc}
              onkeydown={onTaskKeydown}
              style:--min-rows={3}
              spellcheck="false"
              aria-label="Task description"
            ></textarea>
            <div class="task-add-row">
              <button type="button" class="btn small" onclick={cancelAddTask}>Cancel</button>
              <button type="submit" class="btn small primary" disabled={draft.taskTitle.trim() === '' || draft.taskBusy}>
                {draft.taskBusy ? 'Adding…' : 'Add'}
              </button>
            </div>
          </form>
        {/if}

        {#if tasks.length === 0}
          <p class="empty-line dim">
            {isCodex
              ? 'Codex does not publish a plan — only tasks you add here appear.'
              : 'No tasks yet. They appear when the agent plans its work.'}
          </p>
        {:else}
          <ul class="tasks" data-testid="task-list">
            {#each tasks as t (t.id)}
              <li
                class="task task-{t.status}"
                class:from-board={t.source === 'user'}
                class:nudge-pending={t.nudge_pending}
                title={t.description ? `${t.status.replace('_', ' ')} — ${t.description}` : t.status.replace('_', ' ')}
                data-testid="task-row"
                data-source={t.source}
              >
                <span class="task-glyph" aria-hidden="true"><Icon name={TASK_ICON[t.status]} size={12} /></span>
                <span class="sr-only">{TASK_LABEL[t.status]}: </span>
                <span class="task-title">{t.title}</span>
                {#if t.source === 'user'}
                  <Badge tone="accent" label="From board" title="Added from the board / Activity panel" />
                {/if}
                {#if t.nudge_pending}
                  <Badge tone="warn" label="Queued" title="Waiting to be handed to the agent" />
                {/if}
              </li>
            {/each}
          </ul>
          {#if isCodex}
            <p class="empty-line dim hint">Codex does not publish a plan — this list holds only the tasks you added.</p>
          {/if}
        {/if}
      {/if}
    </section>

    <!-- Live trail --------------------------------------------------------- -->
    <section class="section grow">
      <div class="section-title">
        <span>Live trail</span>
        {#if trail.length > 0}
          <span class="count">{isFiltered ? `${filtered.length}/${trail.length}` : trail.length}</span>
        {/if}
      </div>

      <div class="filters">
        <div class="segmented" role="group" aria-label="Show activity from">
          {#each SOURCE_TABS as t (t.id)}
            <button type="button" aria-pressed={sourceFilter === t.id} onclick={() => (sourceFilter = t.id)}>{t.label}</button>
          {/each}
        </div>
        <div class="filter-row2">
          <div class="side-search search">
            <Icon name="search" size={13} />
            <input dir="ltr" placeholder="Filter…" aria-label="Filter the trail" bind:value={query} spellcheck="false" />
            {#if query}
              <button type="button" class="icon-btn clear-q" title="Clear filter" aria-label="Clear filter" onclick={() => (query = '')}>
                <Icon name="x" size={12} />
              </button>
            {/if}
          </div>
          <button
            type="button"
            class="err-toggle"
            class:on={errorsOnly}
            aria-pressed={errorsOnly}
            title="Show errors only"
            onclick={() => (errorsOnly = !errorsOnly)}
          >
            Errors{#if errorCount > 0} ({errorCount}){/if}
          </button>
        </div>
      </div>

      {#if canEdit}
        <div class="note-add">
          <input dir="auto"
            class="note-input"
            placeholder="Add a note…"
            aria-label="Note"
            bind:value={draft.note}
            onkeydown={onNoteKeydown}
            spellcheck="false"
          />
          <button
            type="button"
            class="note-btn"
            title={draft.note.trim() === '' ? 'Type a note first' : 'Add note'}
            aria-label="Add note"
            disabled={draft.note.trim() === '' || draft.adding}
            onclick={addNote}
          >
            <Icon name="plus" size={13} />
          </button>
        </div>
      {/if}

      {#if filtered.length === 0}
        <p class="empty-line dim">
          {trail.length === 0 ? 'No activity recorded yet.' : 'Nothing matches this filter.'}
        </p>
      {:else}
        <ul class="trail" bind:this={trailEl} bind:clientHeight={trailWin.viewH} onscroll={trailWin.onscroll}>
          {#if trailRange.top}<li style:height="{trailRange.top}px" aria-hidden="true"></li>{/if}
          {#each filtered.slice(trailRange.start, trailRange.end) as e (e.id)}
            {@const filePath = trailFilePath(e)}
            <li class="trail-row src-{e.source} kind-{e.kind} lvl-{e.level}">
              {#snippet rowMain()}
                <span class="row-icon"><Icon name={KIND_ICON[e.kind] ?? 'dot'} size={12} /></span>
                <span class="row-body">
                  <span class="row-summary">{e.summary}</span>
                  <span class="row-meta">
                    <span class="row-src">{sourceLabel(e.source)}</span>
                    <span class="row-time mono" title={formatActivityTime(e.ts)}>{rel(e.ts)}</span>
                    {#if e.detail != null}
                      <Icon name={expanded[e.id] ? 'chevronDown' : 'chevronRight'} size={12} />
                    {/if}
                  </span>
                </span>
              {/snippet}
              <div class="row-line">
                {#if e.detail != null}
                  <button type="button" class="row-main clickable" aria-expanded={!!expanded[e.id]} onclick={() => toggle(e.id)}>
                    {@render rowMain()}
                  </button>
                {:else if filePath}
                  <button type="button" class="row-main clickable" title={`Open ${filePath} in Files`} onclick={() => openFile.open(filePath)}>
                    {@render rowMain()}
                  </button>
                {:else}
                  <div class="row-main">{@render rowMain()}</div>
                {/if}
                {#if filePath && e.detail != null}
                  <button type="button" class="icon-btn row-act" title="Open in Files" aria-label="Open file in Files" onclick={() => openFile.open(filePath)}>
                    <Icon name="file" size={12} />
                  </button>
                {/if}
                {#if e.kind === 'command'}
                  <button type="button" class="icon-btn row-act" title="Copy command" aria-label="Copy command" onclick={() => void copyContent(e.summary, 'command')}>
                    <Icon name="copy" size={12} />
                  </button>
                {/if}
              </div>
              {#if e.detail != null && expanded[e.id]}
                <div class="detail-wrap">
                  <button type="button" class="icon-btn detail-copy" title="Copy details" aria-label="Copy details" onclick={() => void copyContent(pretty(e.detail), 'details')}>
                    <Icon name="copy" size={12} />
                  </button>
                  <pre class="row-detail mono">{pretty(e.detail)}</pre>
                </div>
              {/if}
            </li>
          {/each}
          {#if trailRange.bottom}<li style:height="{trailRange.bottom}px" aria-hidden="true"></li>{/if}
        </ul>
      {/if}
    </section>
    {/if}
  </div>
{/if}

<style>
  .activity { display: flex; flex-direction: column; height: 100%; min-height: 0; }
  .section {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-block: 10px;
    padding-inline: 10px;
    border-block-end: 1px solid var(--separator);
  }
  .section.grow { flex: 1; min-height: 0; border-block-end: none; }
  .section-title {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--text-dim);
  }
  .fold-btn {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    border: none;
    background: transparent;
    color: inherit;
    font: inherit;
    letter-spacing: inherit;
    text-transform: inherit;
    padding-block: 2px;
    padding-inline: 2px 6px;
    border-radius: var(--radius-s);
    cursor: pointer;
  }
  .fold-btn:hover { background: var(--hover); color: var(--text); }
  .fold-btn:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .count {
    font-size: var(--fs-xs);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    color: var(--text-dim);
    background: var(--surface-2);
    border-radius: 999px;
    padding-block: 2px;
    padding-inline: 6px;
  }
  .empty-line { font-size: var(--fs-xs); line-height: 1.4; margin-block: 2px; margin-inline: 0; }
  .title-right { display: inline-flex; align-items: center; gap: 6px; }
  .count.nudge { color: var(--warning); background: var(--status-warn-soft); }
  .add-task-btn {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    block-size: 20px;
    padding-inline: 6px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: 0;
    text-transform: none;
    cursor: pointer;
  }
  .add-task-btn:hover { border-color: var(--accent); color: var(--accent-text); }
  .task-add { display: flex; flex-direction: column; gap: 4px; margin-block: 2px 4px; }
  .task-input {
    inline-size: 100%;
    box-sizing: border-box;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
    padding-block: 4px;
    padding-inline: 8px;
    outline: none;
    resize: vertical;
  }
  .task-input:focus { border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong); }
  .task-input.desc { min-block-size: 34px; }
  .task-add-row { display: flex; justify-content: flex-end; gap: 6px; }
  .task.nudge-pending .task-glyph { animation: otto-pulse 1.4s ease-in-out infinite; }
  .hint { margin-block-start: 4px; }
  .progress-track { block-size: 4px; border-radius: 999px; background: var(--surface-2); overflow: hidden; }
  .progress-fill { block-size: 100%; background: var(--accent); border-radius: 999px; }
  .tasks {
    list-style: none;
    margin-block: 2px 0;
    margin-inline: 0;
    padding: 0;
    max-block-size: 220px;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .task { display: flex; align-items: baseline; gap: 6px; font-size: var(--fs-s); line-height: 1.35; }
  .task-glyph { flex-shrink: 0; font-size: var(--fs-xs); inline-size: 12px; text-align: center; color: var(--text-dim); }
  .task-title { min-inline-size: 0; word-break: break-word; }
  .task-in_progress .task-glyph { color: var(--accent-text); }
  .task-in_progress .task-title { color: var(--text); font-weight: 600; }
  .task-completed .task-glyph { color: var(--success); }
  .task-completed .task-title { color: var(--text-dim); text-decoration: line-through; }
  .task-blocked .task-glyph { color: var(--danger); }
  .task-cancelled .task-title { color: var(--text-dim); text-decoration: line-through; opacity: 0.7; }
  /* Stacked narrow-friendly filters */
  .filters { display: flex; flex-direction: column; gap: 6px; }
  .filter-row2 { display: flex; align-items: center; gap: 6px; }
  .search { flex: 1; inline-size: auto; min-inline-size: 0; }
  .clear-q { inline-size: 20px; block-size: 20px; flex-shrink: 0; }
  .err-toggle {
    flex-shrink: 0;
    block-size: 26px;
    padding-inline: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    font-weight: 500;
    cursor: pointer;
    white-space: nowrap;
  }
  .err-toggle:hover { background: var(--hover); color: var(--text); }
  .err-toggle.on { background: var(--danger-soft); border-color: var(--danger); color: var(--danger); font-weight: 600; }
  .err-toggle:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  /* Note input */
  .note-add { display: flex; gap: 6px; }
  .note-input {
    flex: 1;
    min-inline-size: 0;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    font-size: var(--fs-xs);
    padding-block: 4px;
    padding-inline: 8px;
    outline: none;
  }
  .note-input:focus { border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong); }
  .note-btn {
    flex-shrink: 0;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    inline-size: 28px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    cursor: pointer;
  }
  .note-btn:disabled { opacity: var(--disabled-opacity); cursor: default; }
  .note-btn:not(:disabled):hover { border-color: var(--accent); color: var(--accent-text); }
  /* Trail */
  .trail {
    list-style: none;
    margin-block: 4px 0;
    margin-inline: 0;
    padding: 0;
    overflow-y: auto;
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .row-line { display: flex; align-items: flex-start; gap: 2px; }
  .row-main { flex: 1; min-inline-size: 0; display: flex; align-items: flex-start; gap: 8px; padding: 4px; border-radius: var(--radius-s); }
  .row-main.clickable { cursor: pointer; border: 0; background: none; color: inherit; font: inherit; text-align: start; }
  .row-main.clickable:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .row-main:hover { background: var(--hover); }
  .row-act { flex-shrink: 0; inline-size: 22px; block-size: 22px; margin-block-start: 2px; opacity: 0; transition: opacity var(--dur-fast) ease-out; }
  .row-line:hover .row-act, .row-line:focus-within .row-act { opacity: 1; }
  @media (hover: none) { .row-act { opacity: 0.7; } }
  .row-icon { flex-shrink: 0; margin-block-start: 2px; color: var(--text-dim); display: inline-flex; }
  .kind-command .row-icon, .kind-skill .row-icon, .src-user .row-icon { color: var(--accent-text); }
  .lvl-warn .row-icon { color: var(--warning); }
  .lvl-error .row-icon { color: var(--danger); }
  .row-body { display: block; min-inline-size: 0; flex: 1; }
  .row-summary { display: block; font-size: var(--fs-s); line-height: 1.35; color: var(--text); word-break: break-word; }
  .kind-command .row-summary { font-family: var(--font-mono); font-size: var(--fs-xs); }
  .lvl-warn .row-summary { color: var(--warning); }
  .lvl-error .row-summary { color: var(--danger); }
  .row-meta { display: flex; align-items: center; gap: 6px; margin-block-start: 2px; }
  .row-src { font-size: var(--fs-xs); text-transform: uppercase; letter-spacing: 0.06em; color: var(--text-dim); }
  .src-user .row-src { color: var(--accent-text); }
  .row-time { font-size: var(--fs-xs); color: var(--text-dim); }
  .detail-wrap { position: relative; margin-block: 2px 4px; margin-inline: 24px 0; }
  .detail-copy { position: absolute; inset-block-start: 4px; inset-inline-end: 4px; inline-size: 22px; block-size: 22px; background: var(--surface); }
  .row-detail {
    margin: 0;
    padding-block: 6px;
    padding-inline: 8px 28px;
    background: var(--surface-2);
    border-radius: var(--radius-s);
    font-size: var(--fs-xs);
    line-height: 1.4;
    color: var(--text-dim);
    white-space: pre-wrap;
    word-break: break-word;
    max-block-size: 220px;
    overflow: auto;
  }
  .load-state { margin-block-end: 8px; }
</style>
