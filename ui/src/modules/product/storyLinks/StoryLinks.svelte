<script lang="ts">
  // A Jira story's development links (backlog E1/E2). Jira's branches are
  // tied to a registered repository only by its remote; a same-named or
  // ambiguous repository needs the person's choice, which is kept per person
  // and story (survives reload and workspace switches) and re-checked against
  // the repositories they can see now. Opening switches to the repository's
  // workspace first; Back returns to the story. Nothing here creates a
  // branch or worktree, starts a session or sends anything: a story with no
  // branch gets an editable draft to copy.
  import Modal from '../../../lib/components/Modal.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { api } from '../../../lib/api/client';
  import { copyText } from '../../../lib/clipboard';
  import { router } from '../../../lib/router.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { untrack } from 'svelte';
  import type { Repo } from '../../../lib/api/types/git';
  import {
    branchRoute, correctionsOf, draftFor, pick, prFor, prRoute, remove, resolve, restore, serialize, storeKey,
    type Corrections, type JiraBranch, type JiraPr, type LinkRow, type RepoRef,
  } from './storyLinkModel.ts';

  interface Props { storyId: string; storyKey: string; storyTitle: string; branches: JiraBranch[]; prs: JiraPr[]; onclose: () => void }
  let { storyId, storyKey, storyTitle, branches, prs, onclose }: Props = $props();

  // Everything story-specific derives from the current props (and signed-in
  // person): a story or account switch never reads or writes the previous
  // story's corrections or draft.
  const key = $derived(storeKey(auth.me?.id ?? '', storyId));
  let repos = $state.raw<RepoRef[] | null>(null);
  let loadErr = $state('');
  /** Bumped after a write so `corrections` re-reads storage for the current key. */
  let rev = $state(0);
  /** Kept only when storage refuses a write, per key. */
  let unsaved = $state.raw<Record<string, Corrections>>({});
  const corrections = $derived.by(() => { void rev; return unsaved[key] ?? read(key); });
  let choosing = $state<{ key: string; row: string } | null>(null);
  let choice = $state('');
  let notice = $state('');
  let message = $state('');
  let draft = $state<{ key: string; branch: string; prompt: string } | null>(null);
  const current = $derived(draft && draft.key === key ? draft : { key, ...draftFor(storyKey, storyTitle) });

  function read(k: string): Corrections { try { return correctionsOf(localStorage.getItem(k)); } catch { return {}; } }
  function save(next: Corrections): void {
    const k = key;
    try {
      localStorage.setItem(k, serialize(next));
      const { [k]: _, ...rest } = unsaved;
      unsaved = rest;
    } catch {
      unsaved = { ...unsaved, [k]: next };
      message = 'This browser would not keep the change; it lasts until you close the dialog.';
    }
    rev++;
  }
  let loadSeq = 0;
  async function load(): Promise<void> {
    const seq = ++loadSeq;
    loadErr = '';
    try {
      const list = await api.get<Repo[]>('/git/repos');
      if (seq !== loadSeq) return;
      repos = list.map((r) => ({ id: r.id, workspace_id: r.workspace_id, name: r.name, path: r.path, remote_url: r.remote_url }));
    } catch (e) { if (seq === loadSeq) loadErr = loadErrorText(e); }
  }
  void load();

  // Any navigation (another story, another module, Back) closes the dialog:
  // it never stays over a page it does not describe.
  const openedAt = untrack(() => router.parts);
  $effect(() => { if (router.parts !== openedAt) onclose(); });

  const rows = $derived(repos ? resolve(branches, repos, corrections) : []);
  const wsName = (id: string) => ws.workspaceById.get(id)?.name ?? 'another workspace';
  const repoLabel = (r: RepoRef) => r.name + ' · ' + wsName(r.workspace_id) + ' · ' + r.path;

  function startChoice(row: LinkRow): void {
    choosing = { key, row: row.key };
    choice = (row.repo ?? row.candidates[0])?.id ?? '';
  }
  function link(row: LinkRow): void {
    const repo = repos?.find((r) => r.id === choice);
    if (!repo) return;
    save(pick(corrections, row.key, repo, Date.now()));
    choosing = null;
    notice = 'Linked ' + row.branch.name + ' to ' + repo.name + ' in ' + wsName(repo.workspace_id) + '. Kept for this story on this device.';
  }
  function unlink(row: LinkRow): void {
    save(remove(corrections, row.key, Date.now()));
    notice = 'Removed the link to ' + row.branch.name + '. Jira is unchanged.';
  }
  function undoRemove(row: LinkRow): void {
    save(restore(corrections, row.key));
    notice = 'Restored ' + row.branch.name + '.';
  }

  async function open(repo: RepoRef, route: string): Promise<void> {
    message = '';
    // Preselect the repository's own workspace, then go; Back returns here.
    if (repo.workspace_id !== ws.currentId && !(await ws.select(repo.workspace_id))) {
      message = 'Couldn’t switch to ' + wsName(repo.workspace_id) + '. Nothing was opened.';
      return;
    }
    if (ws.currentId !== repo.workspace_id) return;
    onclose();
    router.go(route);
  }
  async function copy(text: string, what: string): Promise<void> {
    message = '';
    if (await copyText(text)) notice = 'Copied the ' + what + '. Nothing was created or sent.';
    else message = 'Couldn’t copy the ' + what + ' — select it and copy it yourself.';
  }
</script>

<Modal title="Development for {storyKey}" width={720} onclose={onclose}>
  <div class="sl" data-testid="sl" data-story={storyId}>
    {#if branches.length === 0}
      <section class="sl-draft" data-testid="sl-draft" aria-labelledby="sl-draft-h">
        <h3 id="sl-draft-h">No branch yet — draft only</h3>
        <p class="sl-dim">Jira lists no branch for {storyKey}. Otto creates no branch, worktree or session here and sends nothing; edit and copy what you need.</p>
        <label class="sl-field">Branch name
          <input class="input mono" value={current.branch} oninput={(e) => (draft = { ...current, branch: e.currentTarget.value })} data-testid="sl-draft-branch" spellcheck="false" />
        </label>
        <label class="sl-field">Prompt for an agent
          <textarea class="grow input" style:--min-rows={4} value={current.prompt} oninput={(e) => (draft = { ...current, prompt: e.currentTarget.value })} data-testid="sl-draft-prompt"></textarea>
        </label>
        <div class="sl-actions">
          <button class="btn" data-testid="sl-copy-branch" disabled={!current.branch.trim()} onclick={() => void copy(current.branch.trim(), 'branch name')}>Copy branch name</button>
          <button class="btn" data-testid="sl-copy-prompt" disabled={!current.prompt.trim()} onclick={() => void copy(current.prompt.trim(), 'prompt')}>Copy prompt</button>
        </div>
      </section>
    {:else if !repos || loadErr}
      <LoadState what="repositories" loading={!repos && !loadErr} error={loadErr} onretry={() => void load()} />
    {:else}
      <ul class="sl-list" data-testid="sl-list">
        {#each rows as row (row.key)}
          {@const pr = row.repo ? prFor(row, prs) : null}
          <li class="sl-row" data-testid="sl-row" data-state={row.state} data-branch={row.branch.name}>
            <div class="sl-head">
              <span class="mono sl-branch">{row.branch.name}</span>
              <span class="sl-dim">Jira: {row.branch.repo}</span>
            </div>
            {#if row.repo}<div class="sl-repo" data-testid="sl-repo">{repoLabel(row.repo)}</div>{/if}
            <div class="sl-why" data-testid="sl-why">{row.why}</div>
            {#if choosing?.key === key && choosing.row === row.key}
              {@const candIds = new Set(row.candidates.map((c) => c.id))}
              <div class="sl-actions">
                <label class="sl-field sl-grow">Repository
                  <select class="input" bind:value={choice} data-testid="sl-pick">
                    {#each [...row.candidates, ...repos.filter((r) => !candIds.has(r.id))] as r (r.id)}
                      <option value={r.id}>{repoLabel(r)}</option>
                    {/each}
                  </select>
                </label>
                <button class="btn primary" data-testid="sl-pick-save" disabled={!choice} onclick={() => link(row)}>Link</button>
                <button class="btn" onclick={() => (choosing = null)}>Cancel</button>
              </div>
            {:else}
              <div class="sl-actions">
                {#if row.repo}
                  {@const repo = row.repo}
                  <button class="btn" data-testid="sl-open-branch" onclick={() => void open(repo, branchRoute(repo, row.branch.name))}>Open branch</button>
                  {#if pr}<button class="btn" data-testid="sl-open-pr" onclick={() => void open(repo, prRoute(repo, pr.number))}>Open PR #{pr.number}</button>{/if}
                {/if}
                {#if row.state === 'removed'}
                  <button class="btn" data-testid="sl-restore" onclick={() => undoRemove(row)}>Restore</button>
                {:else}
                  <button class="btn" data-testid="sl-choose" onclick={() => startChoice(row)}>{row.repo ? 'Change…' : 'Choose repository…'}</button>
                  <button class="btn" data-testid="sl-remove" onclick={() => unlink(row)}>Remove link</button>
                {/if}
              </div>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
    {#if message}<p class="sl-error" data-testid="sl-error" use:announceShown={{ text: message, assertive: true }}>{message}</p>{/if}
    <p class="sl-status" role="status" aria-live="polite" data-testid="sl-notice">{notice}</p>
  </div>
</Modal>

<style>
  .sl { display: flex; flex-direction: column; gap: 12px; min-width: 0; }
  .sl-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 8px; }
  .sl-row { border: 1px solid var(--border); border-radius: var(--radius-m); padding: 10px 12px; display: flex; flex-direction: column; gap: 6px; min-width: 0; }
  .sl-row[data-state='choose'], .sl-row[data-state='lost'] { border-color: var(--warning); }
  .sl-row[data-state='removed'] { opacity: 0.75; }
  .sl-head { display: flex; flex-wrap: wrap; gap: 8px; align-items: baseline; }
  .sl-branch { font-weight: 600; overflow-wrap: anywhere; }
  .sl-repo { font-size: var(--fs-s); overflow-wrap: anywhere; }
  .sl-why, .sl-dim { color: var(--text-dim); font-size: var(--fs-s); margin: 0; }
  .sl-actions { display: flex; flex-wrap: wrap; gap: 6px; align-items: flex-end; }
  .sl-field { display: flex; flex-direction: column; gap: 4px; font-size: var(--fs-s); }
  .sl-grow { flex: 1 1 240px; min-width: 0; }
  .sl-draft { display: flex; flex-direction: column; gap: 8px; }
  .sl-draft h3 { margin: 0; font-size: var(--fs-m); }
  .sl-error { color: var(--danger); margin: 0; font-size: var(--fs-s); }
  .sl-status { margin: 0; min-height: 1.2em; font-size: var(--fs-s); }
</style>
