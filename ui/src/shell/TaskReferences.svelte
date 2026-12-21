<script lang="ts">
  import { copyText } from '../lib/clipboard';
  import { confirmer } from '../lib/confirm.svelte';
  import { git } from '../lib/stores/git.svelte';
  import { attachLinks, linkIdentity, type TaskLink, type TaskScope, type WorkspaceTask } from '../lib/workspaceTasks';
  import { importLinks, repoMatches, shareable, shareLinks } from '../lib/workspaceTasksActions';
  import { allowed } from './taskDestinations';

  let { task, scope, save, current }: {
    task: WorkspaceTask; scope: TaskScope; save: (next: WorkspaceTask) => Promise<boolean>; current: () => boolean;
  } = $props();
  const choices = $derived(task.links.filter(shareable));
  let selected = $state<string[]>([]);
  const payload = $derived(shareLinks(choices.filter(l => selected.includes(linkIdentity(l)))));
  let pasted = $state('');
  let status = $state('');

  async function add() {
    const original = task;
    const links = await importLinks(pasted, scope, git.allRepos);
    if (!current() || original !== task || !allowed('git')) return;
    if (!links.length) {
      status = 'Check the references. Each remote must match exactly one repository here.';
      return;
    }
    const ok = await confirmer.ask(links.map(l => l.kind === 'git' ? l.label + ' · ' + l.path : '').join('\n'),
      { title: 'Add these local links?', confirmLabel: 'Add links' });
    if (ok && current() && original === task && allowed('git') && await save(attachLinks(original, links))) pasted = '';
  }

  async function repair(link: Extract<TaskLink, { kind: 'git' }>) {
    const original = task;
    const matches = await repoMatches(link, scope, git.allRepos);
    if (!current() || task !== original || !allowed('git')) return;
    const target = matches.find(r => r.id === link.repo);
    if (!target || target.path === link.path) {
      status = target ? 'This checkout is already linked.' : 'The remote and registered checkout ID must both match.';
      return;
    }
    const ok = await confirmer.ask('The remote and checkout ID match. Verify this worktree before replacing its local path.\n' +
      link.path + ' → ' + target.path + '\n' + (git.statusById[target.id]?.branch || 'Branch unavailable'),
      { title: 'Repair repository link?', confirmLabel: 'Use this worktree' });
    if (!ok || !current() || task !== original || !allowed('git')) return;
    if (await save({ ...original, links: original.links.map(l => l === link ? { ...link, path: target.path } : l) })) status = 'Worktree link repaired.';
  }
</script>

<details>
  <summary>Share or repair Git references</summary>
  <p>Only the remote fingerprint, view and branch or PR number are shared. Review branch names before copying.</p>
  {#each choices as link (linkIdentity(link))}
    <div class="ref">
      <label><input type="checkbox" value={linkIdentity(link)} bind:group={selected} /> {link.label}</label>
      <button class="btn small" onclick={() => void repair(link)}>Check worktree</button>
    </div>
  {:else}
    <p>Save a Git view with a remote to export a reference.</p>
  {/each}
  {#if selected.length}
    <textarea class="input" aria-label="Shared references" dir="ltr" readonly value={payload} rows="5"></textarea>
    <button class="btn" onclick={async () => status = await copyText(payload) ? 'Copied references.' : 'Select the references above to copy them manually.'}>Copy references</button>
  {/if}
  <textarea class="input" aria-label="Import references" placeholder="Paste shared references" dir="ltr" maxlength="64000" rows="3" bind:value={pasted}></textarea>
  <button class="btn" disabled={!pasted.trim()} onclick={() => void add()}>Match local repositories…</button>
  <p role="status">{status}</p>
</details>

<style>
  details { border-block-start: 1px solid var(--border); padding-block: 10px; overflow-wrap: anywhere; }
  summary { cursor: pointer; }
  p { color: var(--text-dim); font-size: var(--fs-s); }
  .ref { display: flex; flex-wrap: wrap; justify-content: space-between; gap: 6px; margin-block: 6px; }
  textarea { display: block; width: 100%; height: auto; margin-block: 8px; resize: vertical; }
  @media (max-width: 640px) { summary, button, label { min-height: 36px; } }
</style>
