<script lang="ts">
  import { onMount } from 'svelte';
  import { api } from '../lib/api/client';
  import type { ProductStory } from '../lib/api/types/product';
  import { confirmer } from '../lib/confirm.svelte';
  import { auth } from '../lib/stores/auth.svelte';
  import { git } from '../lib/stores/git.svelte';
  import { router } from '../lib/router.svelte';
  import { attachLinks, type TaskScope, type WorkspaceTask } from '../lib/workspaceTasks';
  import { progress, tools, validBranch, type Target, type TaskDetails } from '../lib/workspaceTasksDetails';
  import { issuesOf, mergedTask, personalNote, savePersonalNote } from '../lib/workspaceTasksActions';
  import { allowed } from './taskDestinations';
  import { allowResume, compareTargets, currentRemote, describeTarget, inspectFile, agentWarning, verifyRemote, targetFor, toolNames } from './taskResume';
  import { discoverWindows, inviteWindow } from './taskWindows';
  import TaskIssueStatus from './TaskIssueStatus.svelte';
  import TaskCriteria from './TaskCriteria.svelte';
  import TaskReferences from './TaskReferences.svelte';

  let { scope, task, tasks, current, save, merge, close }: {
    scope: TaskScope; task: WorkspaceTask; tasks: WorkspaceTask[]; current: () => boolean;
    save: (next: WorkspaceTask) => Promise<boolean>; merge: (next: WorkspaceTask, source: WorkspaceTask) => Promise<void>; close: () => void;
  } = $props();
  const details = $derived(task.details ?? {});
  const targets = $derived(details.targets ?? []);
  const related = $derived(tasks.filter(t => t.id !== task.id && !t.details?.archived));
  const missing = $derived((details.criteria ?? []).filter(r => !progress(r, task.links).checked).length);
  const files = $derived(task.links.filter(l => l.kind === 'ide' && l.mark));
  let note = $state('');
  let status = $state('');
  let reminder = $state('');
  let peers = $state<string[]>([]);
  let other = $state('');
  let checking = $state(false);
  let inventory = $state<string[]>([]);
  let closed = $state<string[]>([]);
  async function checkStories() {
    const original = task;
    checking = true;
    try {
      const rows = await api.get<ProductStory[]>('/workspaces/' + encodeURIComponent(scope.workspace) + '/product/stories');
      if (!fresh(original) || !allowed('product')) return;
      closed = rows.filter(s => s.workspace_id === scope.workspace && ['done', 'closed'].includes(s.stage.toLowerCase()) &&
        task.links.some(l => l.kind === 'product' && l.id === s.id)).map(s => s.source_key || s.title);
      status = closed.length ? '' : 'No linked stories are marked done.';
    } catch {
      if (fresh(original)) status = 'Couldn’t read story status. Check your access and retry.';
    } finally { checking = false; }
  }
  let changes = $state<Awaited<ReturnType<typeof compareTargets>>>([]);
  let compareError = $state('');
  let active = false;
  onMount(() => {
    active = true;
    note = personalNote(scope, task.id);
    const stop = discoverWindows(scope, id => { if (!peers.includes(id)) peers = [...peers, id]; });
    return () => { stop(); active = false; };
  });
  $effect(() => {
    let live = true;
    const saved = targets;
    changes = [];
    compareError = '';
    if (saved.length) void compareTargets(scope, saved).then(result => {
      if (live) changes = result;
    }, () => { if (live) compareError = 'Couldn’t compare targets. Reopen the picker to retry.'; });
    return () => { live = false; };
  });
  const patch = (value: TaskDetails) => save({ ...task, details: { ...details, ...value } });
  const fresh = (original: WorkspaceTask) => active && current() && task === original;
  async function personal() {
    const original = task, previous = note;
    const text = await confirmer.promptText('Visible only to this account in this workspace on this device. Leave blank to clear.',
      { title: 'Personal next step', initial: previous, confirmLabel: 'Save', allowEmpty: true });
    if (text === null || !fresh(original)) return;
    if (savePersonalNote(scope, task.id, previous, text)) {
      note = text;
      status = 'Personal note saved.';
    } else {
      note = personalNote(scope, task.id);
      status = 'Couldn’t save the note. Check the current copy before editing again.';
    }
  }
  async function branch() {
    const original = task;
    const value = await confirmer.promptText('Choose a default branch for this task. Opening history never checks out a branch.',
      { title: 'Pin a branch', initial: details.branch ?? '', allowEmpty: true, confirmLabel: 'Save',
        validate: v => v && !validBranch(v) ? 'Enter a valid branch name.' : null });
    if (value === null || !fresh(original) || !allowed('git')) return;
    await patch({ branch: value || undefined });
  }
  async function bind(t: Target['tool']) {
    const original = task;
    const live = await targetFor(scope, t);
    if (!fresh(original)) return;
    if (!live) { status = 'Select a ' + toolNames[t] + ' target in this workspace first.'; return; }
    if (await confirmer.ask('Use ' + describeTarget(live) + ' as the intended target? This changes only the task.',
      { title: toolNames[t] + ' target', confirmLabel: 'Bind target' }) && fresh(original)) {
      await patch({ targets: [...targets.filter(x => x.tool !== t), live] });
    }
  }
  async function remote() {
    const original = task, file = await currentRemote(scope);
    if (!fresh(original)) return;
    if (!file) { status = 'Open an SSH file first.'; return; }
    checking = true;
    try {
      const fp = await verifyRemote(scope, file, () => fresh(original) && allowed('ide')).catch(() => false);
      if (!fresh(original)) return;
      if (typeof fp === 'string') await patch({ ssh: { ...file, fingerprint: fp } });
      else status = 'SSH location unchanged. Verify this host in Connections before retrying.';
    } finally { checking = false; }
  }
  async function inspect() {
    const original = task;
    checking = true;
    inventory = [];
    for (const f of files) {
      if (!fresh(original) || !allowed('ide')) break;
      if (f.kind !== 'ide') continue;
      const result = await inspectFile(f).catch(() => null);
      if (!fresh(original) || !allowed('ide')) break;
      inventory = [...inventory, f.label + ' · ' + (!result ? 'Unavailable' : result.changed ? 'Changed on disk since capture · line ' + result.line : 'Unchanged')];
    }
    checking = false;
  }
  async function archive(abandon = false) {
    const original = task;
    const warning = await agentWarning(scope, task);
    if (!fresh(original)) return;
    let reason: string | null = null;
    if (abandon) {
      reason = await confirmer.promptText(warning + missing + ' checks incomplete. Record why you are stopping.',
        { title: 'Abandon task', confirmLabel: 'Archive', validate: v => v.length > 512 ? 'Use 512 characters or fewer.' : null });
      if (!reason) return;
    } else if (!await confirmer.ask(warning + 'Keep this task and its issue keys in the local archive?',
      { title: 'Archive task?', confirmLabel: 'Archive' })) return;
    if (fresh(original)) await patch({ archived: true, issues: issuesOf(original), reason: reason ?? undefined, reminder: undefined });
  }
  async function combine() {
    const source = related.find(t => t.id === other), original = task;
    if (!source) return;
    const { merged, conflicts, additional } = mergedTask(original, source);
    const explain = conflicts.map(l => allowed(l.kind) ? l.label + (l.kind === 'git' ? ' · ' + l.path + ' ' + l.ref : l.kind === 'ide' ? ' · line ' + l.line : '') : 'Unavailable destination');
    const message = 'Add ' + additional.length + ' links and archive “' + source.name + '”. Keep both distinct destinations and the current cursor for repeated files. Notes and evidence stay on each task.\n' +
      (explain.length ? 'Conflicting destinations\n' + explain.join('\n') : 'No conflicting destinations.');
    if (await confirmer.ask(message, { title: 'Merge into ' + task.name + '?', confirmLabel: 'Merge' }) && fresh(original)) await merge(merged, source);
  }
</script>

{#if changes.length || compareError}
  <div class="warning">
    {compareError}
    {#each changes as c}
      <div>{toolNames[c.expected.tool]} · {describeTarget(c.expected)} → {describeTarget(c.actual)}</div>
    {/each}
  </div>
{/if}
{#if note}<p>Next · {note}</p>{/if}
{#if details.reminder}<p>Blocked until {new Date(details.reminder).toLocaleString()}</p>{/if}
{#if details.archived}
  <p>Archived · {issuesOf(task).join(', ')} {details.reason ?? ''}</p>
  <button class="btn" onclick={() => void patch({ archived: false })}>Restore task</button>
{/if}
{#if details.branch && allowed('git')}
  {@const repo = task.links.find(l => l.kind === 'git' && l.tab === 'graph') ?? task.links.find(l => l.kind === 'git')}
  <p>Pinned branch · <bdi>{details.branch}</bdi></p>
  {#if repo?.kind === 'git' && !task.links.some(l => l.kind === 'git' && l.repo === repo.repo && l.tab === 'graph' && l.ref === details.branch)}
    <button class="btn small" onclick={() => repo.kind === 'git' && details.branch && void save(attachLinks(task, [{ ...repo, tab: 'graph', ref: details.branch, label: (git.allRepos.find(r => r.id === repo.repo)?.name || 'Git') + ' · ' + details.branch }]))}>Add pinned history</button>
  {/if}
{/if}
<details>
  <summary>Resume settings and targets</summary>
  <div class="options">
    <button class="btn small" onclick={() => void personal()}>Personal next step…</button>
    {#if allowed('git')}<button class="btn small" onclick={() => void branch()}>Pin branch…</button>{/if}
    {#if auth.isRoot && allowed('ide') && router.module === 'ide'}<button class="btn small" disabled={checking} onclick={() => void remote()}>Attach SSH file…</button>{/if}
    {#if allowed('ide') && files.length}<button class="btn small" disabled={checking} onclick={() => void inspect()}>{checking ? 'Comparing…' : 'Compare files with disk'}</button>{/if}
  </div>
  {#if allowed('ide')}
    {#each inventory as report}<p>{report}</p>{/each}
    {#if details.ssh}
      {@const ssh = details.ssh}
      <p dir="ltr">{ssh.path} · {ssh.line} · {ssh.fingerprint}</p>
      <button class="btn small" disabled={checking || !auth.isRoot} onclick={async () => {
        const original = task;
        const valid = () => fresh(original) && allowed('ide');
        if (!await allowResume(scope, original, valid) || !valid()) return;
        checking = true;
        try {
          if (await verifyRemote(scope, ssh, valid, ssh.fingerprint).catch(() => false)) close();
          else status = 'SSH file stayed closed. Check the active host and fingerprint in Connections.';
        } finally { checking = false; }
      }}>Verify and open SSH file…</button>
    {/if}
  {/if}
  {#if allowed('product') && task.links.some(l => l.kind === 'product')}
    <button class="btn small" disabled={checking} onclick={() => void checkStories()}>Check linked story status</button>
    {#if closed.length}
      <p>{closed.join(', ')} · Done. Consider unlinking obsolete builds, queries and pull requests above. Nothing is removed automatically.</p>
    {/if}
  {/if}
  <TaskIssueStatus {task} {scope} {current} />
  <p>Bind the selection in each tool to compare it whenever you resume.</p>
  {#each tools as t}
    {@const bound = targets.find(x => x.tool === t)}
    <div class="options">
      <span>{toolNames[t]} · {bound ? describeTarget(bound) : 'Unbound'}</span>
      <button class="btn small" aria-label={'Bind current ' + toolNames[t]} onclick={() => void bind(t)}>Bind current…</button>
      {#if bound}
        <button class="btn small ghost" aria-label={'Unbind ' + toolNames[t]} onclick={() => void patch({targets: targets.filter(x => x !== bound)})}>Unbind</button>
      {/if}
    </div>
  {/each}
  {#if peers.length}
    <p>Review this task in another window of this workspace.</p>
    {#each peers as id}
      <button class="btn small" onclick={() => { inviteWindow(scope, id, task.id); status = 'Review the task in ' + id + ' to open related tabs.'; }}>Send to {id}</button>
    {/each}
  {/if}
</details>
<TaskCriteria {task} save={criteria => patch({ criteria })} />
{#if allowed('git')}<TaskReferences {scope} {task} {save} {current} />{/if}
<details>
  <summary>Reminder, merge and archive</summary>
  {#if !details.archived}
    <p>Remind me when this workspace is next visible after the selected local time.</p>
    <div class="options">
      <input class="input" aria-label="Return to blocked task" type="datetime-local" bind:value={reminder} />
      <button class="btn small" disabled={!reminder} onclick={() => {
        const time = Date.parse(reminder);
        if (!(time > Date.now())) status = 'Choose a future date and time.';
        else void patch({ reminder: time });
      }}>Set reminder</button>
      {#if details.reminder}<button class="btn small" onclick={() => void patch({ reminder: undefined })}>Clear reminder</button>{/if}
    </div>
    {#if related.length}
      <div class="options">
        <select class="input" bind:value={other} aria-label="Duplicate task">
          <option value="">Choose a duplicate</option>
          {#each related as t}<option value={t.id}>{t.name}</option>{/each}
        </select>
        <button class="btn small" disabled={!other} onclick={() => void combine()}>Preview merge…</button>
      </div>
    {/if}
    <div class="options">
      <button class="btn small" onclick={() => void archive()}>Archive…</button>
      <button class="btn small" onclick={() => void archive(true)}>Abandon with reason…</button>
    </div>
  {:else}
    <p>Review linked destinations before unlinking. Original files and sessions stay in place.</p>
  {/if}
</details>
<div role="status">{status}</div>

<style>
  details { border-block-start: 1px solid var(--border); padding-block: 10px; overflow-wrap: anywhere; }
  summary { cursor: pointer; }
  p, [role="status"] { color: var(--text-dim); font-size: var(--fs-s); overflow-wrap: anywhere; }
  .warning { color: var(--warning); background: var(--warning-soft); padding: 8px; border-radius: var(--radius-s); overflow-wrap: anywhere; }
  .options { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; margin-block: 8px; }
  .options span, select, input { flex: 1 1 140px; min-width: 0; max-width: 100%; }
  @media (max-width: 640px) { button, summary, input, select { min-height: 36px; } }
</style>
