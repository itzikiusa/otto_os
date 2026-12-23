<script lang="ts">
  // The line above the canvas while a run is on it: "Run in progress ·
  // Working 3m", Open run, the run picker (replay any recent run's states on
  // the graph) and Edit steps (hide the states). While the canvas edits and a
  // run of this workflow is live, one quiet line offers to show it.
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { now, nowMinute, rel } from '../../../lib/stores/now.svelte';
  import { toastError } from '../../../lib/toastError';
  import type { EditorRunView } from './editorRun.svelte';
  import { runBannerWord, runPickLabel } from './runOverlay';

  interface Props {
    view: EditorRunView;
    /** The workflow's current version (a run of an older one says so). */
    version: number;
    onopenrun: (runId: string) => void;
  }
  let { view, version, onopenrun }: Props = $props();

  const run = $derived(view.run);
  const word = $derived(run ? runBannerWord(run, view.live ? now() : nowMinute()) : null);
  const older = $derived(!!run?.workflow_version && run.workflow_version !== version);

  async function pick(e: MouseEvent): Promise<void> {
    const anchor = e.currentTarget as HTMLElement;
    try {
      const rows = await view.recent();
      const t = nowMinute();
      const items: MenuItem[] = rows.length
        ? rows.map((r) => ({ label: runPickLabel(r, t, (iso) => rel(iso)), checked: r.id === view.runId, action: () => void view.show(r.id) }))
        : [{ label: 'No runs yet', disabled: true }];
      ctxMenu.showAt(anchor, items);
    } catch (err) {
      toastError('Couldn’t list the runs', err);
    }
  }
</script>

{#if view.runId}
  <div class="erb" data-testid="wf-editor-runbar" data-run-id={view.runId}>
    <Icon name={view.live ? 'play' : 'clock'} size={12} />
    {#if run && word}
      <span class="erb-what"><strong>{view.live ? 'Run in progress' : 'Showing a run'}</strong> · <span class="erb-word" data-tone={word.tone || undefined}>{word.word}</span>{#if older}<span class="erb-dim">{' · '}ran version {run.workflow_version}</span>{/if}</span>
      <span class="erb-mode" data-testid="wf-editor-run-mode"><Icon name="eye" size={12} /> Viewing the run — a step opens in the run page</span>
    {:else if view.error}
      <span class="erb-what"><LoadState what="the run" variant="compact" error={view.error} empty onretry={() => view.runId && void view.show(view.runId)} /></span>
    {:else}
      <span class="erb-what"><LoadState what="the run" variant="compact" loading /></span>
    {/if}
    <span class="erb-acts">
      <button type="button" class="btn small ghost" data-testid="wf-editor-open-run" onclick={() => view.runId && onopenrun(view.runId)}>Open run</button>
      <button type="button" class="btn small ghost" aria-haspopup="menu" data-testid="wf-editor-run-picker" onclick={(e) => void pick(e)}>Other runs <Icon name="chevronDown" size={12} /></button>
      <button type="button" class="btn small" data-testid="wf-editor-hide-run" title="Hide the run’s states and edit the steps" onclick={() => view.hide()}><Icon name="edit" size={12} /> Edit steps</button>
    </span>
  </div>
{:else if view.liveRuns.length}
  <div class="erb quiet" data-testid="wf-editor-runbar-live">
    <Icon name="play" size={12} />
    <span class="erb-what">{view.liveRuns.length === 1 ? 'A run is in progress' : `${view.liveRuns.length} runs are in progress`}</span>
    <span class="erb-acts">
      <button type="button" class="btn small ghost" onclick={() => void view.show(view.liveRuns[0].run_id)}>Show on canvas</button>
      <button type="button" class="btn small ghost" onclick={() => onopenrun(view.liveRuns[0].run_id)}>Open run</button>
    </span>
  </div>
{/if}

<style>
  .erb {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2) var(--sp-3);
    padding: var(--sp-2) var(--sp-4);
    border-block-end: 1px solid var(--border);
    background: var(--info-soft);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .erb.quiet { background: var(--surface); color: var(--text-dim); }
  .erb :global(svg) { flex: none; color: var(--text-dim); }
  .erb-what { min-inline-size: 0; }
  .erb-what strong { font-weight: 600; }
  .erb-word[data-tone='danger'] { color: var(--danger); }
  .erb-word[data-tone='warning'] { color: var(--warning); }
  .erb-word[data-tone='success'] { color: var(--success); }
  .erb-dim { color: var(--text-dim); }
  .erb-acts { display: inline-flex; align-items: center; gap: var(--sp-1); margin-inline-start: auto; }
  .erb-mode { display: inline-flex; align-items: center; gap: var(--sp-1); color: var(--text-dim); }
</style>
