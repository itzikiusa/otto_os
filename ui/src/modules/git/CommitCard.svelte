<script lang="ts">
  // The commit card — ONE component wherever a checkout's work is committed:
  // the side panel's Git tab and Threads' commit sheet. Every change is
  // included on open (staged when nothing is yet — uncheck a file to leave
  // it out), "Draft with agent" drafts the message on request, and ONE primary follows
  // the checkout's state (lib/gitNextStep.ts): Commit and push → Push (↑N) →
  // Create pull request → Open pull request. A clean tree shows just that
  // next step; on Git's History (layout 'step', a pushed HEAD) only the pull
  // request one — the header carries Push.
  import { onDestroy, untrack } from 'svelte';
  import type { Repo, RepoStatusResp } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { forgeLabel, primaryStep, stateWords } from '../../lib/gitNextStep';
  import { branchPrs } from '../../lib/stores/branchPrs.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import WipPanel from './WipPanel.svelte';
  import { gitBusy, claimVerb } from '../../lib/stores/gitBusy.svelte';
  import { runPush } from './pushFlow';
  import GitToolbar from './GitToolbar.svelte';

  // The Create-PR sheet (it confirms where the PR goes) loads on first use.
  const CreatePrLazy = lazyComponent(() => import('./CreatePr.svelte'));

  interface Props {
    repo: Repo;
    /** 'sheet': the side panel / a dialog over another page (Threads).
     *  'step': Git's History, over the checked-out commit's detail. */
    layout?: 'step' | 'sheet';
    /** After a commit (the sheet closes on it). */
    oncommitted?: () => void;
    /** Open the branch's pull request (Git: its PR view; else the PR route). */
    onopenpr?: (n: number) => void;
    /** Open the conflict resolver. */
    onresolve?: () => void;
  }
  let { repo, layout = 'sheet', oncommitted, onopenpr, onresolve }: Props = $props();
  // A successful commit removes the dirty WipPanel before its promise
  // resolves. A closing card, in contrast, must leave its successor alone.
  let alive = true;
  onDestroy(() => { alive = false; });

  const status = $derived(git.statusById[repo.id] ?? null);
  let error = $state<string | null>(null);

  let loadReqId = 0;
  async function load(): Promise<void> {
    const reqId = ++loadReqId;
    const id = repo.id;
    error = null;
    try {
      await git.refreshStatus(id);
      if (reqId === loadReqId && repo.id === id) error = git.statusErrorById[id] ?? null;
    } catch (e) {
      if (reqId === loadReqId && repo.id === id) error = loadErrorText(e);
    }
  }

  // Read the status if nobody has yet.
  $effect(() => {
    if (!status) untrack(() => !error && void load());
  });

  const dirty = $derived((status?.changes.length ?? 0) > 0);
  const forge = $derived(forgeLabel(repo));
  const branch = $derived(status?.branch && status.branch !== '(detached)' ? status.branch : null);
  const pr = $derived(dirty ? null : branchPrs.prFor(repo, branch));
  const next = $derived(
    primaryStep({
      changes: status?.changes.length ?? 0,
      branch,
      upstream: status?.upstream ?? null,
      ahead: status?.ahead ?? 0,
      remote: !!repo.remote_url,
      forge: !!forge,
      prNumber: pr?.number ?? null,
      prChecked: dirty || branchPrs.checked(repo, branch),
    }),
  );
  // Re-read the branch's PR on mount and whenever push state moves (deduping identical re-runs).
  let prevPushKey: string | null = null;
  $effect(() => {
    const b = branch;
    const pushKey = `${repo.id}:${b ?? ''}:${status?.ahead ?? ''}:${status?.upstream ?? ''}`;
    if (prevPushKey === pushKey) return;
    prevPushKey = pushKey;
    untrack(() => branchPrs.forget(repo, b));
  });
  const checking = $derived(!dirty && next.kind === 'none' && !branchPrs.checked(repo, branch));
  const CLEAN_TITLE: Record<string, string> = {
    none: 'Nothing to commit',
    push: 'Ready to push',
    publish: 'Ready to publish',
    'create-pr': 'Pushed — ready for a pull request',
    pr: 'Up to date with its pull request',
    commit: 'Nothing to commit',
  };
  const held = $derived(gitBusy[repo.id]);
  const busy = $derived((next.kind === 'push' || next.kind === 'publish') && (!!held?.remote || held?.local === 'commit'));
  let prOpen = $state(false);

  async function runNext(): Promise<void> {
    const s = status;
    if (!s) return;
    if (next.kind === 'push' || next.kind === 'publish') {
      if (!branch) return;
      const release = claimVerb(repo.id, 'push');
      if (!release) return;
      try {
        await runPush(repo.id, { branch, upstream: s.upstream }, (st) => git.setStatus(repo.id, st));
      } finally {
        release();
      }
    } else if (next.kind === 'create-pr') {
      prOpen = true;
    } else if (next.kind === 'pr' && pr) {
      onopenpr?.(pr.number);
    }
  }
  $effect(() => {
    if (prOpen && CreatePrLazy.error) {
      toasts.error('Couldn’t open Create pull request', CreatePrLazy.error);
      prOpen = false;
      CreatePrLazy.retry();
    }
  });
</script>

{#snippet nextCard(s: RepoStatusResp)}
  <div class="cc-card" data-testid="commit-card-next">
    <div class="cc-text">
      <p class="cc-title">{checking ? 'Checking for a pull request…' : CLEAN_TITLE[next.kind]}</p>
      <p class="cc-sub">
        {#if branch}<span class="mono" dir="ltr">{branch}</span>{' · '}{/if}{stateWords({ changes: 0, ahead: s.ahead, behind: s.behind, upstream: s.upstream, branch })}{#if pr}<span>{' · '}pull request #{pr.number} is open</span>{/if}
      </p>
    </div>
    <div class="cc-actions">
      {#if next.kind !== 'none'}
        <button
          type="button"
          class="btn primary cc-btn"
          data-testid="commit-card-primary"
          data-kind={next.kind}
          disabled={busy}
          onpointerenter={() => next.kind === 'create-pr' && CreatePrLazy.prefetch()}
          onclick={() => void runNext()}
        >
          <Icon name={next.kind === 'push' || next.kind === 'publish' ? 'arrowUp' : 'pr'} size={14} />
          {busy && held?.remote === 'push' ? 'Pushing…' : next.label}
        </button>
      {/if}
    </div>
  </div>
{/snippet}

<div class="commit-card-host" class:sheet={layout === 'sheet'} class:step={layout === 'step'} data-testid="commit-card-host">
  {#if layout === 'sheet' && status}
    <!-- Over another page (Agents' Git tab, Threads): pulling and pushing
         without leaving it. Push hides while the card's primary is Push. -->
    <div class="cc-sync">
      <GitToolbar variant="sync" repoId={repo.id} {status} push={dirty || (next.kind !== 'push' && next.kind !== 'publish')} onstatus={(st) => git.setStatus(repo.id, st)} />
    </div>
  {/if}
  {#if status && dirty}
    <WipPanel
      repoId={repo.id}
      {status}
      remote={!!repo.remote_url}
      includeAll
      onstatus={(st) => git.setStatus(repo.id, st)}
      oncommitted={() => { if (alive) oncommitted?.(); }}
      {onresolve}
    />
  {:else if layout === 'step' && status && (next.kind === 'create-pr' || next.kind === 'pr')}
    <div class="cc-step">{@render nextCard(status)}</div>
  {:else if layout === 'step'}
    <!-- Nothing for History to add: no PR step, or still looking. -->
  {:else if status && !dirty}
    <!-- A clean tree: just the next step, in words. -->
    <div class="cc-clean">
      {@render nextCard(status)}
    </div>
  {:else}
    <LoadState loading={!error} {error} what="changes" onretry={() => void load()} />
  {/if}
</div>

{#if prOpen && CreatePrLazy.component}
  {@const CreatePr = CreatePrLazy.component}
  <CreatePr
    repoId={repo.id}
    initialSource={branch ?? undefined}
    onclose={() => (prOpen = false)}
    oncreated={(created) => {
      prOpen = false;
      branchPrs.forget(repo, branch);
      onopenpr?.(created.number);
    }}
  />
{/if}

<style>
  .commit-card-host {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .commit-card-host > :global(.wip-panel) {
    flex: 1;
    min-height: 0;
  }
  .cc-clean {
    padding: 12px;
  }
  .commit-card-host.step {
    height: auto;
    flex-shrink: 0;
  }
  .cc-step {
    padding: 8px 12px;
    border-bottom: 1px solid var(--border);
  }
  .cc-step .cc-card {
    max-inline-size: none;
    padding: 10px 12px;
  }
  .cc-sync {
    flex-shrink: 0;
    padding-block: 6px 0;
    padding-inline: 12px;
  }
  .cc-card {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 12px;
    max-inline-size: 760px;
    margin-inline: auto;
    padding: 14px 16px;
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    background: var(--surface-2);
  }
  .cc-text {
    flex: 1;
    min-width: 0;
  }
  .cc-title {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  .cc-sub {
    margin: 4px 0 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .cc-actions {
    display: flex;
    gap: 8px;
  }
  @media (max-width: 1024px) {
    .cc-actions {
      flex: 1 1 100%;
    }
    .cc-btn {
      flex: 1;
      min-height: 44px;
      justify-content: center;
    }
  }
</style>
