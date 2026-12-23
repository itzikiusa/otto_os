<script lang="ts">
  // The ONE git action a thread's checkout is ready for (Commit → Push →
  // Create PR → "PR #N", threadDetails.ts) and, behind its chevron, every
  // step. It leads the page header (`header`) and, on a phone or tablet, is a
  // row of the panel's details (ThreadDetailsCard). Commit opens Git's changes
  // panel over the thread; Push and Create PR confirm where things go first.
  import type { Repo } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { router } from '../../lib/router.svelte';
  import { branchPrs as threadPrs } from '../../lib/stores/branchPrs.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { gitAction } from './threadDetails';
  import { forgeLabel } from './threadsHelpers';
  import { threads } from './threadsStore.svelte';

  // The Create-PR sheet (outward confirm lives there) loads on first open, not with the page.
  const CreatePrLazy = lazyComponent(() => import('../git/CreatePr.svelte')); // ui-guards: allow — Threads reuses the one Create-PR sheet

  let { repo, header = false }: { repo: Repo; header?: boolean } = $props();

  let gitMenuEl = $state<HTMLButtonElement | null>(null);
  let prOpen = $state(false);
  const status = $derived(git.statusById[repo.id] ?? null);
  const branch = $derived(status?.branch || null);
  const forge = $derived(forgeLabel(repo));
  const pr = $derived(threadPrs.prFor(repo, branch));
  const action = $derived(
    gitAction({
      changes: status?.changes.length ?? 0,
      branch,
      upstream: status?.upstream ?? null,
      ahead: status?.ahead ?? 0,
      remote: !!repo.remote_url,
      forge: !!forge,
      prNumber: pr?.number ?? null,
    }),
  );
  /** In the header a step that asks something first ends in "…". */
  const label = $derived(header && action.kind !== 'pr' ? `${action.label}…` : action.label);
  const hint = $derived(
    action.kind === 'create-pr' ? `Open a pull request on ${forge} — you review it before it is sent`
      : action.kind === 'push' || action.kind === 'publish' ? 'Asks where it goes first'
      : action.kind === 'commit' ? 'Review the changes and commit' : undefined,
  );

  $effect(() => {
    git.ensureStatus(repo.id);
    return git.subscribeRepo(repo.id);
  });

  // A sheet that failed to load says so instead of silently not opening.
  $effect(() => {
    if (prOpen && CreatePrLazy.error) {
      toasts.error('Couldn’t open Create PR', CreatePrLazy.error);
      prOpen = false;
      CreatePrLazy.retry();
    }
  });

  // The commit sheet (Git's changes panel over the thread) loads on first open.
  const CommitSheetLazy = lazyComponent(() => import('./ThreadCommitSheet.svelte'));
  let commitOpen = $state(false);
  $effect(() => {
    if (commitOpen && CommitSheetLazy.error) {
      toasts.error('Couldn’t open the commit sheet', CommitSheetLazy.error);
      commitOpen = false;
      CommitSheetLazy.retry();
    }
  });
  function commit(_r: Repo): void {
    commitOpen = true;
  }

  function runAction(): void {
    if (action.kind === 'commit') commit(repo);
    else if (action.kind === 'push' || action.kind === 'publish') void pushBranch(repo);
    else if (action.kind === 'create-pr') prOpen = true;
    else if (action.kind === 'pr') threads.setInspectorTab('pr');
  }

  // The action's chevron: every git step, whatever the state; rows that can't
  // apply are disabled and say why.
  function openGitMenu(): void {
    if (!gitMenuEl) return;
    const r = repo;
    const dirty = (status?.changes.length ?? 0) > 0;
    const canPush = !!branch && !!r.remote_url && (!status?.upstream || (status?.ahead ?? 0) > 0);
    const items: MenuItem[] = [
      { label: 'Commit…', icon: 'commit', disabled: !dirty, title: dirty ? 'Review the changes and commit' : 'Nothing to commit', action: () => commit(r) },
      {
        label: status?.upstream ? 'Push…' : 'Publish branch…',
        icon: 'arrowUp',
        hint: status?.upstream && status.ahead ? `↑${status.ahead}` : undefined,
        disabled: !canPush,
        title: canPush ? undefined : !r.remote_url ? 'This repo has no remote' : branch ? 'Nothing to push' : 'Check out a branch first',
        action: () => void pushBranch(r),
      },
      pr
        ? { label: `View PR #${pr.number}`, icon: 'pr', action: () => threads.setInspectorTab('pr') }
        : { label: 'Create PR…', icon: 'pr', disabled: !forge, title: forge ? undefined : 'This repo has no supported remote', action: () => (prOpen = true) },
    ];
    ctxMenu.showAt(gitMenuEl, items, { align: 'end' });
  }

  async function pushBranch(r: Repo): Promise<void> {
    const st = git.statusById[r.id];
    if (!st?.branch) return;
    const dest = st.upstream ?? `origin/${st.branch}`;
    const n = st.ahead ?? 0;
    const ok = await confirmer.ask(
      st.upstream
        ? `Push ${n === 1 ? '1 commit' : `${n} commits`} on ${st.branch} to ${dest}${forge ? ` (${forge})` : ''}? Everyone with access to the remote can see them.`
        : `Publish ${st.branch} to ${dest}${forge ? ` (${forge})` : ''}? Everyone with access to the remote can see it.`,
      { title: st.upstream ? 'Push to remote' : 'Publish branch', confirmLabel: st.upstream ? 'Push' : 'Publish', danger: false },
    );
    if (!ok) return;
    const { runPush } = await import('../git/pushFlow'); // ui-guards: allow — the Git page's one push flow (rejected-push handling)
    await runPush(r.id, st, () => {});
  }

  /** From the header a sheet leaves the toolbar (its actions fold and it blurs
   *  what is behind it); first in the document, so a confirm still stacks above. */
  function sheetHost(node: HTMLElement): { destroy(): void } | undefined {
    if (!header) return;
    document.body.prepend(node);
    return { destroy: () => node.remove() };
  }

  const ACTION_ICON = { commit: 'commit', push: 'arrowUp', publish: 'arrowUp', 'create-pr': 'pr', pr: 'pr', none: 'pr' } as const;
</script>

{#if status && action.kind !== 'none'}
  <div class={header ? 'tgs' : 'dc-line'} data-keep>
    <button
      type="button"
      class={header ? 'btn' : 'dc-row dc-grow'}
      title={hint}
      data-testid={header ? 'threads-git-action' : 'details-git-action'}
      data-kind={action.kind}
      onpointerenter={() => action.kind === 'create-pr' && CreatePrLazy.prefetch()}
      onclick={runAction}
    >
      {#if header}{label}{:else}<Icon name={ACTION_ICON[action.kind]} size={14} /><span class="dc-label">{label}</span>{/if}
    </button>
    <button bind:this={gitMenuEl} type="button" class="icon-btn" class:dc-more={!header} aria-haspopup="menu" aria-label="Commit, push or open a pull request" title="Commit, push or open a pull request" data-testid={header ? 'threads-git-menu' : 'details-git-menu'} onclick={openGitMenu}>
      <Icon name="chevronDown" size={12} />
    </button>
  </div>
{/if}

{#if commitOpen || prOpen}
<div use:sheetHost>
{#if commitOpen && CommitSheetLazy.component}
  {@const CommitSheet = CommitSheetLazy.component}
  <CommitSheet {repo} onclose={() => (commitOpen = false)} />
{/if}

{#if prOpen && CreatePrLazy.component}
  {@const CreatePr = CreatePrLazy.component}
  <CreatePr
    repoId={repo.id}
    initialSource={branch ?? undefined}
    onclose={() => (prOpen = false)}
    oncreated={(created) => {
      prOpen = false;
      threadPrs.forget(repo, branch);
      router.go(`git/${encodeURIComponent(repo.id)}/pr/${created.number}`);
    }}
  />
{/if}
</div>
{/if}

<style>
  .tgs {
    display: inline-flex;
    align-items: center;
    gap: 2px;
  }
</style>
