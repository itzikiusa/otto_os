<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { announceShown } from '../lib/announce.svelte';
  import Skeleton from '../lib/components/Skeleton.svelte';
  import Modal from '../lib/components/Modal.svelte';
  import { confirmer } from '../lib/confirm.svelte';
  import { newId } from '../lib/id';
  import { rememberWork } from '../lib/rememberWork';
  import { sidePane } from '../lib/stores/sidePane.svelte';
  import { nativePaneAvailable } from '../lib/nativePane';
  import { ws } from '../lib/stores/workspace.svelte';
  import { taskPicker, type EditorCaptureReport } from '../lib/taskTargets.svelte';
  import { plural } from '../lib/plural';
  import {
    attachLinks, linkIdentity, readTasks, writeTasks,
    type TaskLink, type TaskScope, type TaskSnapshot, type WorkspaceTask,
  } from '../lib/workspaceTasks';
  import { changedParts, issuesOf, lastActive, matchesIssue, personalNote, rememberActive, savePersonalNote } from '../lib/workspaceTasksActions';
  import { agentWarning } from './taskResume';
  import { requestedTask, clearRequest } from './taskWindows';
  import TaskOptions from './TaskOptions.svelte';
  import { toasts } from '../lib/toast.svelte';
  import { allowed, canOpenConnectionLink, currentIdeCaptureReport, currentLinks, openOwningConnection, inspectorLink, openTaskLink, sameScope, showInspector } from './taskDestinations';

  let { scope }: { scope: TaskScope } = $props();
  let snapshot = $state.raw<TaskSnapshot | null>(null);
  let selected = $state(requestedTask);
  let pasted = $state('');
  let inspector = $state.raw<TaskLink | null>(null);
  let park = $state(false);
  let groupThreads = $state(false);
  let restoreInspector = $state(false);
  let links = $state.raw<TaskLink[]>([]);
  let ideCapture = $state.raw<EditorCaptureReport | null>(null);
  let loading = $state(true);
  let busy = $state(false);
  let confirming = false;
  let loadSeq = 0;
  let destroyed = false;
  $effect(() => () => {
    destroyed = true;
    loadSeq++;
  });
  let error = $state('');
  let includeTabs = $state(false);
  let selectBox = $state<HTMLSelectElement>();
  let newButton = $state<HTMLButtonElement>();
  const tasks = $derived(snapshot?.tasks ?? []);
  const task = $derived(tasks.find(t => t.id === selected) ?? tasks[0]);
  const page = $derived(links[0]);
  const suggestions = $derived(pasted ? tasks.filter(t => matchesIssue(t, pasted)) : []);
  const last = $derived(task && lastActive(scope, task));
  const threadCount = $derived(task?.links.filter(l => l.kind === 'threads').length ?? 0);
  $effect(() => {
    void task?.id;
    groupThreads = false;
    park = false;
    restoreInspector = false;
  });
  const side = $derived(task?.details?.inspector ? task.links.find(l => l.uid === task?.details?.inspector) : null);
  const unrelated = $derived(ws.openTabs.filter(id => {
    const session = ws.getSession(id);
    return session && session.kind === 'agent' && session.workspace_id === scope.workspace && !ws.threadPanesSet.has(id) &&
      !task?.links.some(l => (l.kind === 'agents' || l.kind === 'threads') && l.id === id);
  }));
  const already = $derived(page && task?.links.some(l => linkIdentity(l) === linkIdentity(page)));
  const relatedTabs = $derived.by(() => {
    const seen = new Set<string>();
    for (const link of task?.links ?? []) {
      if (link.kind !== 'ide' && link.kind !== 'agents') continue;
      const group = link.kind === 'ide' ? JSON.stringify([link.project, link.root]) : link.kind;
      if (seen.has(group)) return true;
      seen.add(group);
    }
    return false;
  });
  const names = { agents: 'Agent', threads: 'Thread', product: 'Story', api: 'Request', ide: 'File', git: 'Git', ci: 'Build', database: 'Query' };

  const close = () => { taskPicker.scope = null; };
  const current = () => scope === taskPicker.scope && sameScope(scope);
  $effect(() => { if (!sameScope(scope)) close(); });

  async function reload(preselected = false) {
    const seq = typeof loadSeq === 'number' ? ++loadSeq : 0;
    const stale = () => (typeof destroyed === 'boolean' && destroyed) || (typeof loadSeq === 'number' && seq !== loadSeq) || !current();
    loading = true;
    error = '';
    includeTabs = false;
    links = [];
    if (typeof ideCapture !== 'undefined') ideCapture = null;
    snapshot = readTasks(scope);
    const atStart = selected;
    if (!snapshot) error = 'Couldn’t read the saved tasks. The local copy is unchanged.';
    try {
      const nextCapture = typeof currentIdeCaptureReport === 'function' ? currentIdeCaptureReport(scope) : null;
      const nextLinks = await currentLinks(scope);
      if (stale()) return;
      if (typeof ideCapture !== 'undefined') ideCapture = nextCapture;
      links = nextLinks;
      if (preselected) return;
      if (links.length && selected === atStart) {
        const match = tasks.find(t => !t.details?.archived && t.links.some(l => linkIdentity(l) === linkIdentity(links[0])));
        selected = match?.id ?? selected;
      }
    } catch {
      if (!stale()) error = 'Couldn’t load the current item. Try again or open another saved link.';
    } finally { if (!stale()) loading = false; }
  }
  function refresh() {
    inspector = null;
    const requested = !!requestedTask;
    clearRequest();
    void reload(requested);
    const seq = loadSeq;
    void inspectorLink(scope).then(link => {
      if (seq === loadSeq && current() && !destroyed) inspector = link;
    }).catch(() => { /* Other panes may still be captured independently. */ });
  }
  onMount(() => {
    refresh();
    const changed = (event: StorageEvent) => {
      if (!snapshot || snapshot.key !== event.key || snapshot.raw === event.newValue || !current()) return;
      const latest = readTasks(scope);
      const parts = task ? changedParts(task, latest?.tasks.find(t => t.id === task?.id)) : [];
      error = 'Another window changed ' + (parts.length ? parts.join(', ') : 'the task list') + '. Reload before saving.';
    };
    window.addEventListener('storage', changed);
    return () => window.removeEventListener('storage', changed);
  });

  async function change(next: WorkspaceTask[], id: string, opened?: TaskLink) {
    if (!current() || !snapshot) return false;
    const saved = writeTasks(scope, snapshot, next);
    if (!saved) {
      error = 'Couldn’t save. Another window may have edited these tasks, or device storage is unavailable. Reload to try again.';
      return false;
    }
    error = '';
    if (opened?.uid && next[0]) {
      rememberWork({ kind: 'task', uid: opened.uid }, scope.workspace);
      rememberActive(scope, next[0], opened.uid);
    }
    snapshot = saved;
    taskPicker.revision++;
    selected = id;
    includeTabs = false;
    await tick();
    (tasks.length ? selectBox : newButton)?.focus();
    return true;
  }

  function put(t: WorkspaceTask, attaching = false) {
    return change([t, ...tasks.filter(x => x.id !== t.id)], t.id, attaching ? t.links[0] : undefined);
  }
  function capture(t: WorkspaceTask) {
    const captured = attachLinks(t, [...links, ...(inspector ? [inspector] : [])]);
    const uid = inspector && captured.links.find(l => inspector && linkIdentity(l) === linkIdentity(inspector))?.uid;
    if (uid) captured.details = { ...captured.details, inspector: uid, detached: sidePane.nativeState?.mode === 'side' };
    return put(captured, true);
  }
  function quickCapture() {
    const name = page?.label ?? inspector?.label;
    if (!name) return;
    let unique = name;
    for (let i = 2; tasks.some(t => t.name === unique); i++) unique = name + ' (' + i + ')';
    return capture({ id: newId(), name: unique, links: [] });
  }
  async function merge(next: WorkspaceTask, source: WorkspaceTask) {
    await change([next, ...tasks.filter(t => t.id !== next.id).map(t => t.id !== source.id ? t : {
      ...t, details: { ...t.details, archived: true, issues: issuesOf(t), reminder: undefined },
    })], next.id);
  }
  async function nameTask(existing?: WorkspaceTask) {
    if (busy || (typeof confirming === 'boolean' && confirming) || (typeof destroyed === 'boolean' && destroyed) || !current()) return;
    if (typeof confirming === 'boolean') confirming = true;
    let raw: string | null = null;
    try {
      raw = await confirmer.promptText(
        existing ? 'Choose a name for this task.' : 'Save links on this device for the current account and workspace. Task names and file paths stay local.',
        { title: existing ? 'Rename task' : 'New workspace task', confirmLabel: existing ? 'Rename' : 'Create',
          placeholder: 'Task name', initial: existing?.name ?? '',
          validate: v => tasks.some(t => t.id !== existing?.id && t.name.trim() === v.trim()) ? 'Choose another name in this workspace.' : null },
      );
    } finally {
      if (typeof confirming === 'boolean') confirming = false;
    }
    const name = raw?.trim();
    if (!name || busy || (typeof destroyed === 'boolean' && destroyed) || !current()) return;
    await put(existing ? { ...existing, name, details: { ...existing.details, issues: issuesOf(existing) } } : { id: newId(), name, links: [] });
  }

  async function remove(t: WorkspaceTask, warning: Promise<string> | string = '', note = '') {
    if (busy || (typeof confirming === 'boolean' && confirming) || (typeof destroyed === 'boolean' && destroyed) || !current()) return;
    if (typeof confirming === 'boolean') confirming = true;
    let ok = false;
    try {
      const message = await warning;
      if (!current() || (typeof destroyed === 'boolean' && destroyed)) return;
      ok = await confirmer.ask(message + 'Remove “' + t.name + '” and its local links and personal note? Files, sessions and other items will stay where they are.',
        { title: 'Remove task?', confirmLabel: 'Remove', danger: true });
    } finally {
      if (typeof confirming === 'boolean') confirming = false;
    }
    if (!ok || busy || (typeof destroyed === 'boolean' && destroyed) || !current()) return;
    if (await change(tasks.filter(other => other.id !== t.id), '')) savePersonalNote(scope, t.id, note, '');
  }

  async function open(t: WorkspaceTask, link: TaskLink, only = false, parked: string[] = [], companion?: TaskLink | null, together = false) {
    if (busy) return;
    const original = snapshot;
    const unchanged = () => !!original && original.raw === readTasks(scope)?.raw;
    const stale = 'The saved task changed in another window. Reload to view the latest links.';
    if (!unchanged()) {
      error = stale;
      return;
    }
    error = '';
    busy = true;
    try {
      if (await openTaskLink(scope, link, t.links, () => current() && unchanged(), only, together)) {
        if (current() && unchanged() && parked.length) {
          for (const id of parked) if (unrelated.includes(id)) ws.closeTab(id);
          toasts.push('info', 'Unrelated tabs parked', 'Sessions continue running.', 12000, {
            action: { label: 'Reopen tabs', run: () => { if (sameScope(scope)) ws.addTaskTabs(parked); } },
          });
        }
        if (companion && companion !== link && !await showInspector(scope, companion, () => current() && unchanged(), t.details?.detached).catch(() => false)) {
          toasts.info('Inspector stayed closed', 'Check the current side pane and access to the saved item.');
        }
        close();
      } else if (!unchanged()) {
        error = stale;
      } else {
        error = link.kind === 'database'
          ? 'Select the original database connection and check that the saved query still exists in this workspace. Then try the link again.'
          : 'Couldn’t open this link. Check access or return to the item and save it again. Other links are unchanged.';
      }
    } catch {
      error = 'Couldn’t verify the saved item. Check the connection and your access, then try the link again.';
    } finally { busy = false; }
  }
  async function openConnection(owner: { id: string; name: string }) {
    if (busy) return;
    busy = true;
    error = '';
    try {
      if (await openOwningConnection(scope, owner, current)) close();
      else error = 'Couldn’t open the owning connection with your current access.';
    } finally { busy = false; }
  }
  async function unlink(t: WorkspaceTask, link: TaskLink) {
    const details = t.details?.inspector && t.details.inspector === link.uid
      ? { ...t.details, inspector: undefined, detached: undefined } : t.details;
    await put({ ...t, details, links: t.links.filter(l => l !== link) });
  }
</script>

<Modal title="Workspace tasks" width={560} onclose={close} dismissable={!busy}>
  <p class="hint">{ws.current?.name} · Saved on this device</p>
  {#if tasks.length}
    <input dir="ltr" class="input issue" aria-label="Find task by issue key" placeholder="Paste an issue key or link" bind:value={pasted} />
    {#if pasted}
      <div class="line">
        {#each suggestions as candidate}
          <button class="btn small" onclick={() => { selected = candidate.id; pasted = ''; }}>{candidate.name}{candidate.details?.archived ? ' · Archived' : ''}</button>
        {:else}<span class="hint">No matching task here.</span>{/each}
      </div>
    {/if}
  {/if}
  <div class="line">
    {#if task}
      <select class="input" bind:this={selectBox} aria-label="Saved task" value={task.id} disabled={busy}
        onchange={(e) => { selected = e.currentTarget.value; includeTabs = false; park = false; restoreInspector = false; error = ''; }}>
        {#each tasks as t (t.id)}<option value={t.id}>{t.name}{t.details?.archived ? ' · Archived' : ''}</option>{/each}
      </select>
    {/if}
    {#if !loading && (page || inspector)}
      <button class="btn" disabled={busy || !snapshot} onclick={() => void quickCapture()}>Capture panes ({links.length + (inspector ? 1 : 0)})</button>
    {/if}
    <button class="btn" class:primary={!task} bind:this={newButton} disabled={busy || !snapshot || loading} onclick={() => void nameTask()}>New task…</button>
  </div>
  {#if loading}
    <Skeleton rows={1} label="the current item" />
  {:else if !task}
    <p class="hint">Group sessions, files, stories, Git views, requests, queries and CI runs to return to them later.</p>
  {:else if page}
    <div class="capture">
      <div class="line">
        <span class="label">{names[page.kind]} · {page.label}{#if page.kind === 'ide'} · line {page.line}{/if}</span>
        <button class="btn primary" disabled={busy} onclick={() => task && void put(attachLinks(task, includeTabs ? links : [page]), true)}>
          {already ? 'Update link' : 'Add to task'}
        </button>
      </div>
      {#if links.length > 1}
        <label><input type="checkbox" bind:checked={includeTabs} /> Include other open {page.kind === 'ide' ? 'files' : 'sessions'} ({links.length - 1})</label>
        {#if includeTabs && page.kind === 'ide'}
          <ul class="preview-list" aria-label="Qualified files">
            {#each links as item (linkIdentity(item))}
              {#if item.kind === 'ide'}
                <li class="preview-row">
                  <span class="mono" dir="ltr">{item.label}</span>
                  <span class="hint-inline">line {item.line}, col {item.col}</span>
                </li>
              {/if}
            {/each}
          </ul>
        {/if}
      {/if}
    </div>
  {:else if !task.links.length && !(ideCapture && ideCapture.excluded.length > 0)}
    <p class="hint">Open a session, local IDE file, story, repository, request, query or CI run in this workspace to add it.</p>
  {/if}
  {#if task && inspector}
    <button class="btn small" disabled={busy} onclick={() => task && void capture(task)}>Include inspector · {inspector.label}</button>
  {/if}
  {#if !loading && ideCapture && ideCapture.excluded.length > 0}
    <div class="omissions" data-testid="task-capture-omissions">
      <div class="line">
        <span class="omissions-title">Excluded from task ({plural(ideCapture.excluded.length, 'tab')})</span>
        {#if ideCapture.owningConnection}
          {#if canOpenConnectionLink()}
            <button type="button" class="btn small ghost" disabled={busy} onclick={() => ideCapture?.owningConnection && void openConnection(ideCapture.owningConnection)} data-testid="task-owning-connection-link">
              Open connection · {ideCapture.owningConnection.name}
            </button>
          {:else}
            <span class="hint-inline">Owning connection unavailable with current access</span>
          {/if}
        {/if}
      </div>
      <ul class="omissions-list" aria-label="Excluded editor tabs">
        {#each ideCapture.excluded as item (item.file + ':' + item.reason)}
          <li class="omission-row">
            <span class="omission-name mono" dir="ltr">{item.label}</span>
            <span class="omission-reason">{item.explanation}</span>
          </li>
        {/each}
      </ul>
    </div>
  {/if}
  {#if error}
    <div class="line"><span use:announceShown={{ text: error, assertive: true }} class="error">{error}</span>
      <button class="btn" disabled={loading || busy} onclick={refresh}>Reload</button>
    </div>
  {/if}
  {#if task}
    {#if last}
      <div class="line resume">
        <button class="btn small" disabled={busy || !allowed(last.kind)} onclick={() => task && last && void open(task, last, true)}>Resume last pane only</button>
        <span class="hint last">{allowed(last.kind) ? last.label : 'Unavailable'}</span>
      </div>
      {#if task.links.some(l => l.kind === 'agents') && unrelated.length}
        <label><input type="checkbox" bind:checked={park} /> Park {unrelated.length} unrelated agent tabs when opening an agent</label>
      {/if}
      {#if threadCount && allowed('threads')}
        <label><input type="checkbox" bind:checked={groupThreads} /> Open {threadCount > 4 ? 'up to 4 linked threads' : threadCount > 1 ? 'linked threads together' : 'this thread alone'} and park other thread panes</label>
      {/if}
      {#if side}<label><input type="checkbox" bind:checked={restoreInspector} /> Reopen the saved inspector {task.details?.detached && nativePaneAvailable ? 'in a detached window' : 'alongside'}</label>{/if}
    {/if}
    <ul aria-label="Task links">
      {#each task.links as link (linkIdentity(link))}
        <li class="line">
          <button class="btn ghost destination" disabled={busy || !allowed(link.kind)} onclick={() => task && void open(task, link, false, park && link.kind === 'agents' ? [...unrelated] : [], restoreInspector ? side : null, groupThreads && link.kind === 'threads')}>
            <span>{names[link.kind]} · {allowed(link.kind) ? link.label : 'Unavailable with current access'}</span>
            {#if link.kind === 'database' && allowed('database') && link.plan}
              <span class="path">{link.plan.engine} · {link.plan.nodes} plan nodes · {link.plan.digest.slice(0, 12)} · Opens the query without running Explain</span>
            {/if}
            {#if allowed(link.kind) && (link.kind === 'ide' || link.kind === 'git')}
              <span class="path" dir="ltr">{link.kind === 'git' ? link.path : link.file + ' · ' + link.line}</span>
            {/if}
          </button>
          {#if link.kind === 'database' && allowed('database') && link.plan?.outline}
            <details class="outline">
              <summary>View plan outline</summary>
              <p class="hint">Captured operations only. Warnings were present on marked steps. Names and predicates are omitted.</p>
              {#each link.plan.outline as step}
                <div dir="ltr">{'· '.repeat(Math.min(12, step.depth))}{step.op}{step.warning ? ' · Warning' : ''}</div>
              {/each}
              {#if link.plan.nodes > link.plan.outline.length}<p class="hint">Showing the first {link.plan.outline.length} operations.</p>{/if}
            </details>
          {/if}
          <button class="btn ghost small" aria-label={'Unlink ' + (allowed(link.kind) ? link.label : names[link.kind])}
            disabled={busy} onclick={() => task && void unlink(task, link)}>Unlink</button>
        </li>
      {/each}
    </ul>
    <p class="hint" role="status">{busy ? 'Checking access…' : task.links.length
      ? relatedTabs ? 'Choose a link to open it. Related file or agent tabs reopen in the background.' : 'Choose a link to open it.'
      : 'This task has no links yet.'}</p>
    {#key task.id}
      <fieldset disabled={busy}>
        <TaskOptions {task} {tasks} {scope} {current} save={t => put(t)} {merge} {close} />
      </fieldset>
    {/key}
  {/if}
  {#snippet footer()}
    {#if task}
      <button class="btn ghost task-action" disabled={busy} onclick={() => task && void nameTask(task)}>Rename…</button>
      <button class="btn ghost task-action" disabled={busy} onclick={() => task && void remove(task, agentWarning(scope, task), personalNote(scope, task.id))}>Remove…</button>
    {/if}
    <button class="btn task-action" disabled={busy} onclick={close}>Done</button>
  {/snippet}
</Modal>

<style>
  fieldset { padding: 0; margin: 0; border: 0; min-width: 0; }
  .resume { margin-block: 8px; }
  .last { min-width: 0; flex: 1 1 100px; }
  .outline { flex: 1 1 100%; order: 1; font-size: var(--fs-s); overflow-wrap: anywhere; }
  .outline summary { cursor: pointer; }
  .issue { width: 100%; margin-block-end: 8px; }
  .line { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  select, .label, .destination, .error { flex: 1 1 140px; min-width: 0; overflow-wrap: anywhere; }
  .line button, .capture + button { max-width: 100%; overflow-wrap: anywhere; white-space: normal; height: auto; min-height: 26px; }
  .hint, .path { color: var(--text-dim); font-size: var(--fs-s); overflow-wrap: anywhere; }
  .hint { margin: 8px 0; }
  .error { color: var(--danger); }
  .capture { margin-block: 14px; }
  label { display: flex; align-items: center; gap: 6px; margin-top: 6px; }
  ul { margin: 0; padding: 0; }
  li { border-top: 1px solid var(--border); padding-block: 6px; }
  .destination { display: flex; align-items: stretch; flex-direction: column; gap: 2px; text-align: start; white-space: normal; height: auto; }
  .path { text-align: start; }
  .preview-list, .omissions-list { margin-block: 6px 0; padding: 0; list-style: none; }
  .preview-row { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding-block: 2px; border-top: 0; font-size: var(--fs-s); }
  .hint-inline { color: var(--text-dim); font-size: var(--fs-xs); }
  .omissions {
    margin-block: 10px; padding-block: 8px; padding-inline: 10px;
    background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-m);
  }
  .omissions-title { font-size: var(--fs-s); font-weight: 600; color: var(--text); flex: 1 1 140px; }
  .omission-row { display: flex; flex-direction: column; gap: 2px; padding-block: 4px; border-top: 1px solid var(--border); }
  .omission-name { font-size: var(--fs-xs); font-weight: 500; color: var(--text); overflow-wrap: anywhere; }
  .omission-reason { font-size: var(--fs-xs); color: var(--text-dim); overflow-wrap: anywhere; }
  @media (max-width: 640px) {
    .line button, .capture + button, .task-action, .line select, .issue, label { min-height: 44px; }
  }
</style>
