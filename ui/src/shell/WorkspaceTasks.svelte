<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { announceShown } from '../lib/announce.svelte';
  import Skeleton from '../lib/components/Skeleton.svelte';
  import Modal from '../lib/components/Modal.svelte';
  import { confirmer } from '../lib/confirm.svelte';
  import { newId } from '../lib/id';
  import { rememberWork } from '../lib/rememberWork';
  import { ws } from '../lib/stores/workspace.svelte';
  import { taskPicker } from '../lib/taskTargets.svelte';
  import {
    attachLinks, linkIdentity, readTasks, writeTasks,
    type TaskLink, type TaskScope, type TaskSnapshot, type WorkspaceTask,
  } from '../lib/workspaceTasks';
  import { allowed, currentLinks, openTaskLink, sameScope } from './taskDestinations';

  let { scope }: { scope: TaskScope } = $props();
  let snapshot = $state.raw<TaskSnapshot | null>(null);
  let selected = $state('');
  let links = $state.raw<TaskLink[]>([]);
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

  async function reload() {
    const seq = typeof loadSeq === 'number' ? ++loadSeq : 0;
    const stale = () => (typeof destroyed === 'boolean' && destroyed) || (typeof loadSeq === 'number' && seq !== loadSeq) || !current();
    loading = true;
    error = '';
    includeTabs = false;
    links = [];
    snapshot = readTasks(scope);
    const atStart = selected;
    if (!snapshot) error = 'Couldn’t read the saved tasks. The local copy is unchanged.';
    try {
      const nextLinks = await currentLinks(scope);
      if (stale()) return;
      links = nextLinks;
      if (links.length && selected === atStart) {
        const match = tasks.find(t => t.links.some(l => linkIdentity(l) === linkIdentity(links[0])));
        selected = match?.id ?? selected;
      }
    } catch {
      if (!stale()) error = 'Couldn’t load the current item. Try again or open another saved link.';
    } finally { if (!stale()) loading = false; }
  }
  onMount(() => { void reload(); });

  async function change(next: WorkspaceTask[], id: string, opened?: TaskLink) {
    if (!current() || !snapshot) return;
    const saved = writeTasks(scope, snapshot, next);
    if (!saved) {
      error = 'Couldn’t save. Another window may have edited these tasks, or device storage is unavailable. Reload to try again.';
      return;
    }
    error = '';
    if (opened?.uid) rememberWork({ kind: 'task', uid: opened.uid }, scope.workspace);
    snapshot = saved;
    taskPicker.revision++;
    selected = id;
    includeTabs = false;
    await tick();
    (tasks.length ? selectBox : newButton)?.focus();
  }

  function put(t: WorkspaceTask, attaching = false) {
    return change([t, ...tasks.filter(x => x.id !== t.id)], t.id, attaching ? t.links[0] : undefined);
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
    await put(existing ? { ...existing, name } : { id: newId(), name, links: [] });
  }

  async function remove(t: WorkspaceTask) {
    if (busy || (typeof confirming === 'boolean' && confirming) || (typeof destroyed === 'boolean' && destroyed) || !current()) return;
    if (typeof confirming === 'boolean') confirming = true;
    let ok = false;
    try {
      ok = await confirmer.ask('Remove “' + t.name + '” and its local links? Files, sessions and other items will stay where they are.',
        { title: 'Remove task?', confirmLabel: 'Remove', danger: true });
    } finally {
      if (typeof confirming === 'boolean') confirming = false;
    }
    if (!ok || busy || (typeof destroyed === 'boolean' && destroyed) || !current()) return;
    await change(tasks.filter(other => other.id !== t.id), '');
  }

  async function open(t: WorkspaceTask, link: TaskLink) {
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
      if (await openTaskLink(scope, link, t.links, () => current() && unchanged())) {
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
  async function unlink(t: WorkspaceTask, link: TaskLink) {
    await put({ ...t, links: t.links.filter(l => l !== link) });
  }
</script>

<Modal title="Workspace tasks" width={560} onclose={close} dismissable={!busy}>
  <p class="hint">{ws.current?.name} · Saved on this device</p>
  <div class="line">
    {#if task}
      <select class="input" bind:this={selectBox} aria-label="Saved task" value={task.id} disabled={busy}
        onchange={(e) => { selected = e.currentTarget.value; includeTabs = false; error = ''; }}>
        {#each tasks as t (t.id)}<option value={t.id}>{t.name}</option>{/each}
      </select>
    {/if}
    <button class="btn" class:primary={!task} bind:this={newButton} disabled={busy || !snapshot || loading} onclick={() => void nameTask()}>New task…</button>
  </div>
  {#if loading}
    <Skeleton rows={1} label="the current item" />
  {:else if !task}
    <p class="hint">Group sessions, files, stories, Git views, saved requests, queries and Jenkins builds to return to them later.</p>
  {:else if page}
    <div class="capture">
      <div class="line">
        <span class="label">{names[page.kind]} · {page.label}</span>
        <button class="btn primary" disabled={busy} onclick={() => task && void put(attachLinks(task, includeTabs ? links : [page]), true)}>
          {already ? 'Update link' : 'Add to task'}
        </button>
      </div>
      {#if links.length > 1}
        <label><input type="checkbox" bind:checked={includeTabs} /> Include other open {page.kind === 'ide' ? 'files' : 'sessions'} ({links.length - 1})</label>
      {/if}
    </div>
  {:else if !task.links.length}
    <p class="hint">Open a session, local IDE file, story, repository, saved request, saved query or Jenkins build in this workspace to add it.</p>
  {/if}
  {#if error}
    <div class="line"><span use:announceShown={{ text: error, assertive: true }} class="error">{error}</span>
      <button class="btn" disabled={loading || busy} onclick={() => void reload()}>Reload</button>
    </div>
  {/if}
  {#if task}
    <ul aria-label="Task links">
      {#each task.links as link (linkIdentity(link))}
        <li class="line">
          <button class="btn ghost destination" disabled={busy || !allowed(link.kind)} onclick={() => task && void open(task, link)}>
            <span>{names[link.kind]} · {allowed(link.kind) ? link.label : 'Unavailable with current access'}</span>
            {#if allowed(link.kind) && (link.kind === 'ide' || link.kind === 'git')}
              <span class="path" dir="ltr">{link.kind === 'git' ? link.path : link.file + ' · ' + link.line}</span>
            {/if}
          </button>
          <button class="btn ghost small" aria-label={'Unlink ' + (allowed(link.kind) ? link.label : names[link.kind])}
            disabled={busy} onclick={() => task && void unlink(task, link)}>Unlink</button>
        </li>
      {/each}
    </ul>
    <p class="hint" role="status">{busy ? 'Checking access…' : task.links.length
      ? relatedTabs ? 'Choose a link to open it. Related file or agent tabs reopen in the background.' : 'Choose a link to open it.'
      : 'This task has no links yet.'}</p>
  {/if}
  {#snippet footer()}
    {#if task}
      <button class="btn ghost task-action" disabled={busy} onclick={() => task && void nameTask(task)}>Rename…</button>
      <button class="btn ghost task-action" disabled={busy} onclick={() => task && void remove(task)}>Remove…</button>
    {/if}
    <button class="btn task-action" disabled={busy} onclick={close}>Done</button>
  {/snippet}
</Modal>

<style>
  .line { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  select, .label, .destination, .error { flex: 1 1 140px; min-width: 0; overflow-wrap: anywhere; }
  .hint, .path { color: var(--text-dim); font-size: var(--fs-s); overflow-wrap: anywhere; }
  .hint { margin: 8px 0; }
  .error { color: var(--danger); }
  .capture { margin-block: 14px; }
  label { display: flex; align-items: center; gap: 6px; margin-top: 6px; }
  ul { margin: 0; padding: 0; }
  li { border-top: 1px solid var(--border); padding-block: 6px; }
  .destination { display: flex; align-items: stretch; flex-direction: column; gap: 2px; text-align: start; white-space: normal; height: auto; }
  .path { text-align: start; }
  @media (max-width: 640px) {
    .line button, .task-action, .line select, label { min-height: 44px; }
  }
</style>
