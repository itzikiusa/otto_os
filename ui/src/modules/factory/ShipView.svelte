<script lang="ts">
  // Ship: the gate above it says why none can be opened, or opens the pull request sheet (preview → confirm,
  // always — even hands-off never opens one by itself); after that, the PR's
  // number, title and state linking out. An item finished
  // without one says where its work is and how to bring it into the checkout.
  // Otto never merges.
  //
  // Merged or closed on the Git host: nobody tells Otto, so while this view is
  // showing it asks the host on open and every two minutes, until the pull
  // request is merged or closed. A failed read keeps the last known state.
  import { untrack } from 'svelte';
  import { shortenHomePath } from '../../lib/homePath';
  import Icon from '../../lib/components/Icon.svelte';
  import StatusGlyph from '../../lib/components/StatusGlyph.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { openExternal } from '../../lib/external';
  import { gitApi } from '../../lib/api/git';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import type { FactoryItemDetail, FactoryPrRef, FlowRunSnapshot } from '../../lib/api/types';
  import { prStateOnHost } from './factoryModel';
  import { bringHome, shipRepos } from './factoryRun';

  interface Props {
    item: FactoryItemDetail;
    run?: FlowRunSnapshot | null;
    canEdit: boolean;
    /** Open the pull request sheet for one repository of the run. */
    onopen?: (repo: string) => void;
  }
  let { item, run = null, canEdit, onopen }: Props = $props();
  const isPageActive = usePageActive();
  /** By the pull request's address. */
  let onHost = $state.raw<Record<string, FactoryPrRef['state']>>({});
  const stateOf = (pr: FactoryPrRef): FactoryPrRef['state'] => onHost[pr.url] ?? pr.state;
  const prState = $derived(item.pr ? stateOf(item.pr) : undefined);
  const rows = $derived(shipRepos(item));
  /** Every pull request with the registered repository it was opened in. */
  const prs = $derived(
    rows.length
      ? rows.flatMap((r) => (r.pr ? [{ pr: r.pr, repoId: run?.run.pull_requests?.find((p) => p.url === r.pr!.url)?.repo_id ?? null }] : []))
      : item.pr ? [{ pr: item.pr, repoId: item.repo_id }] : [],
  );
  const live = $derived(prs.filter(({ pr }) => stateOf(pr) !== 'merged' && stateOf(pr) !== 'closed'));
  const following = $derived(live.map((x) => x.pr.url).join(' '));
  $effect(() => {
    if (!following) return;
    const poll = untrack(() => pagePollWhileVisible(() => readHost(), { ms: 120_000 }, isPageActive));
    return () => poll.stop();
  });
  async function readHost(): Promise<boolean> {
    const read = await Promise.all(live.map(async ({ pr, repoId }) => {
      const host = repoId ? await gitApi.prs.get(repoId, pr.number).catch(() => null) : null;
      if (host) onHost = { ...onHost, [pr.url]: prStateOnHost(pr, host) };
      return !!host;
    }));
    return read.every(Boolean);
  }
  const STATE = { open: 'Open', draft: 'Draft', merged: 'Merged', closed: 'Closed' } as const;
  const gated = $derived(item.gates.some((g) => g.status === 'open' && g.kind === 'open_pr'));
  const reviewed = $derived(item.stages.find((s) => s.stage === 'review')?.status === 'done' || gated);
  const finished = $derived(item.state === 'done');
  const ended = $derived(item.state === 'stopped' || item.state === 'failed');
  /** The work stays where it is: it is finished without a pull request, or none can be opened. */
  const here = $derived(finished || (gated && item.pull_request?.can_open === false));
  const repo = $derived(run?.run.cwd ?? null);
  /** How to bring one repository of several into its checkout. */
  function commandsFor(repo: string): ReturnType<typeof bringHome> | null {
    const b = finished ? run?.run.branches?.find((x) => x.repo === repo) : undefined;
    return b ? bringHome(b.checkout, b.branch, b.base_branch) : null;
  }
  const commands = $derived(here && item.branch && repo ? bringHome(repo, item.branch, item.changes.base ?? run?.run.base_branch ?? null) : null);
</script>

{#snippet command(what: string, line: string, testid: string)}
  <div class="cmd">
    <span>{what}</span>
    <div class="cmd-line"><code class="mono" dir="ltr" data-testid={testid}>{line}</code>
      <button type="button" class="icon-btn" aria-label="Copy the command: {what}" title="Copy" onclick={() => void copyWithToast(line, 'Command')}><Icon name="copy" size={14} /></button></div>
  </div>
{/snippet}

{#snippet card(pr: FactoryPrRef)}
  {@const now = stateOf(pr)}
  <div class="pr-card">
    <StatusGlyph status={now === 'merged' ? 'success' : now === 'closed' ? 'idle' : 'running'} size={16} />
    <div class="pr-text">
      <button type="button" class="link" onclick={() => void openExternal(pr.url)}>#{pr.number} {pr.title}</button>
      <span class="dim">{STATE[now]}</span>
    </div>
  </div>
{/snippet}

<div class="ship" data-testid="view-ship">
  {#if item.folder}
    <p>There is no pull request: this folder is not in Git.</p>
    <p class="dim">Agents change the files in <code class="mono" dir="ltr">{shortenHomePath(item.folder)}</code> directly, so what they did is already there.</p>
  {:else if rows.length}
    <p class="dim">The run changed {rows.length} repositories. Each gets its own pull request.</p>
    <ul class="repos" data-testid="ship-repos">
      {#each rows as r (r.repo)}
        {@const home = r.pr ? null : commandsFor(r.repo)}
        <li data-testid="ship-repo-{r.repo}">
          <h3 dir="auto">{r.name}</h3>
          {#if r.pr}
            {@render card(r.pr)}
          {:else}
            {#if r.can_open && canEdit && onopen}
              <div><button type="button" class="btn small" data-testid="ship-open-{r.repo}" onclick={() => onopen(r.repo)}>Open pull request…</button></div>
            {:else}
              <p class="dim" dir="auto">{r.reason ?? (canEdit ? 'No pull request.' : 'It waits for someone who can open the pull request.')}</p>
            {/if}
            {#if home}
              <div class="cmds">
                {@render command(`See what it changes in ${r.name}`, home.look, `ship-cmd-look-${r.repo}`)}
                {@render command(`Bring it into the branch you have checked out in ${r.name}`, home.merge, `ship-cmd-merge-${r.repo}`)}
              </div>
            {/if}
          {/if}
        </li>
      {/each}
    </ul>
    <p class="dim">Otto does not merge. Merge them in your Git host or the Git page.</p>
  {:else if item.pr}
    {@render card(item.pr)}
    <p class="dim">Otto does not merge. Merge it in your Git host or the Git page.</p>
  {:else}
    {#if here}
      <div data-testid="ship-where">
        <p>{finished ? 'Finished without a pull request. ' : ''}{#if item.branch}The work is on branch <code class="mono" dir="ltr">{item.branch}</code>{#if repo}{' '}of <code class="mono" dir="ltr">{shortenHomePath(repo)}</code>{/if}. Your checkout does not have it.{:else}The changes are in your checkout{#if repo}, <code class="mono" dir="ltr">{shortenHomePath(repo)}</code>{/if}. Commit them when you are ready.{/if}</p>
      </div>
      {#if commands}
        <div class="cmds">
          <p class="dim">Otto does not merge it for you. In a terminal:</p>
          {@render command('See what it changes', commands.look, 'ship-cmd-look')}
          {@render command('Bring it into the branch you have checked out', commands.merge, 'ship-cmd-merge')}
        </div>
      {/if}
    {:else if ended}
      <p class="dim">This ended before it was ready to ship.</p>
    {:else if !gated || !canEdit}
      <p class="dim">{gated ? 'It waits for someone who can open the pull request.' : reviewed ? 'Review is done. The pull request can be opened when the run has finished.' : 'The pull request can be opened once review is done.'}</p>
    {/if}
  {/if}
</div>

<style>
  .ship { display: flex; flex-direction: column; gap: var(--sp-5); font-size: var(--fs-m); max-inline-size: var(--read-col); }
  .ship p { margin: 0; }
  .dim { color: var(--text-dim); }
  .repos { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: var(--sp-6); }
  .repos li { display: flex; flex-direction: column; gap: var(--sp-3); min-inline-size: 0; }
  .repos h3 { margin: 0; font-size: var(--fs-m); font-weight: 600; }
  .cmds, .cmd { display: flex; flex-direction: column; gap: var(--sp-4); min-inline-size: 0; }
  .cmd { gap: var(--sp-2); }
  .cmd-line { display: flex; gap: var(--sp-2); align-items: center; padding: var(--sp-2) var(--sp-3); border-radius: var(--radius-s); background: var(--surface-2); }
  .cmd-line code { flex: 1; min-inline-size: 0; overflow-wrap: anywhere; font-size: var(--fs-s); }
  .pr-card { display: flex; gap: var(--sp-4); align-items: flex-start; padding: var(--sp-5); border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); }
  .pr-text { display: flex; flex-direction: column; gap: var(--sp-1); min-inline-size: 0; }
  .link { border: 0; background: none; padding: 0; color: var(--accent-text); font: inherit; font-weight: 500; text-align: start; cursor: pointer; }
  .link:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; }
</style>
