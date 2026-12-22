<script lang="ts">
  // Ship: the gate above it opens the pull request sheet (preview → confirm,
  // always — even hands-off never opens one by itself); after that, the PR's
  // number, title and state linking out. An item finished
  // without one says where its work is and how to bring it into the checkout.
  // Otto never merges.
  import { shortenHomePath } from '../../lib/homePath';
  import Icon from '../../lib/components/Icon.svelte';
  import StatusGlyph from '../../lib/components/StatusGlyph.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { openExternal } from '../../lib/external';
  import type { FactoryItemDetail, FlowRunSnapshot } from '../../lib/api/types';
  import { bringHome } from './factoryRun';

  interface Props {
    item: FactoryItemDetail;
    run?: FlowRunSnapshot | null;
    /** Why no pull request can be opened; null = it can, or not known yet. */
    obstacle?: string | null;
    onretry?: () => void;
    canEdit: boolean;
  }
  let { item, run = null, obstacle = null, onretry, canEdit }: Props = $props();
  const STATE = { open: 'Open', draft: 'Draft', merged: 'Merged', closed: 'Closed' } as const;
  const gated = $derived(item.gates.some((g) => g.status === 'open' && g.kind === 'open_pr'));
  const reviewed = $derived(item.stages.find((s) => s.stage === 'review')?.status === 'done' || gated);
  const finished = $derived(item.state === 'done');
  const ended = $derived(item.state === 'stopped' || item.state === 'failed');
  /** The work stays where it is: it is finished without a pull request, or none can be opened. */
  const here = $derived(finished || (reviewed && !!obstacle));
  const repo = $derived(run?.run.cwd ?? null);
  const commands = $derived(here && item.branch && repo ? bringHome(repo, item.branch, item.changes.base ?? run?.run.base_branch ?? null) : null);
</script>

{#snippet command(what: string, line: string, testid: string)}
  <div class="cmd">
    <span>{what}</span>
    <div class="cmd-line"><code class="mono" dir="ltr" data-testid={testid}>{line}</code>
      <button type="button" class="icon-btn" aria-label="Copy the command: {what}" title="Copy" onclick={() => void copyWithToast(line, 'Command')}><Icon name="copy" size={14} /></button></div>
  </div>
{/snippet}

<div class="ship" data-testid="view-ship">
  {#if item.folder}
    <p>There is no pull request: this folder is not in Git.</p>
    <p class="dim">Agents change the files in <code class="mono" dir="ltr">{shortenHomePath(item.folder)}</code> directly, so what they did is already there.</p>
  {:else if item.pr}
    <div class="pr-card">
      <StatusGlyph status={item.pr.state === 'merged' ? 'success' : item.pr.state === 'closed' ? 'idle' : 'running'} size={16} />
      <div class="pr-text">
        <button type="button" class="link" onclick={() => item.pr && void openExternal(item.pr.url)}>#{item.pr.number} {item.pr.title}</button>
        <span class="dim">{STATE[item.pr.state]}</span>
      </div>
    </div>
    <p class="dim">Otto does not merge. Merge it in your Git host or the Git page.</p>
  {:else}
    {#if obstacle && reviewed && !finished}
      <div class="why" data-testid="ship-obstacle"><p>No pull request can be opened. {obstacle}</p>{#if onretry}<button type="button" class="btn small" onclick={onretry}>Check again</button>{/if}</div>
    {/if}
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
  .why { display: flex; flex-wrap: wrap; gap: var(--sp-4); align-items: center; }
  .cmds, .cmd { display: flex; flex-direction: column; gap: var(--sp-4); min-inline-size: 0; }
  .cmd { gap: var(--sp-2); }
  .cmd-line { display: flex; gap: var(--sp-2); align-items: center; padding: var(--sp-2) var(--sp-3); border-radius: var(--radius-s); background: var(--surface-2); }
  .cmd-line code { flex: 1; min-inline-size: 0; overflow-wrap: anywhere; font-size: var(--fs-s); }
  .pr-card { display: flex; gap: var(--sp-4); align-items: flex-start; padding: var(--sp-5); border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); }
  .pr-text { display: flex; flex-direction: column; gap: var(--sp-1); min-inline-size: 0; }
  .link { border: 0; background: none; padding: 0; color: var(--accent-text); font: inherit; font-weight: 500; text-align: start; cursor: pointer; }
  .link:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; }
</style>
