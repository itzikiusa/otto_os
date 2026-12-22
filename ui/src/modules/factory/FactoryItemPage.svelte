<script lang="ts">
  // One work item: the lifecycle rail (with "Result" on top once there is
  // one), the selected stage's artifact in the centre, and the agents working
  // now with the activity log on the right (a thin strip when none is live).
  // A gate shows in FULL only on its own stage; every other stage carries a
  // one-line "Needs you" strip that jumps there. The header never repeats a
  // gate's primary action: its controls live in ⋯.
  import { untrack } from 'svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import StageRail from '../../lib/components/run/StageRail.svelte';
  import GateCard from '../../lib/components/run/GateCard.svelte';
  import { plainText } from '../../lib/plainText';
  import ResultSummary from '../../lib/components/run/ResultSummary.svelte';
  import type { RunStageRow } from '../../lib/components/run/runFormat';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { liveQuery } from '../../lib/live';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { openExternal } from '../../lib/external';
  import type { FactoryGateAction, FactoryStage } from '../../lib/api/types';
  import { factory } from './factoryStore.svelte';
  import { controlItem, copyItemLink, deleteItem, renameItem, resolveGate } from './factoryActions';
  import { costLabel, costTitle, defaultView, formatDuration, isFinished, openGate, queueLine, resultRetry, stageStatusWord, stateWord, AUTONOMY_LABEL, DEPTH_LABEL, STAGE_LABEL, STAGES, type ItemView } from './factoryModel';
  import AgentsPane from './AgentsPane.svelte';
  import SpecView from './SpecView.svelte';
  import PlanView from './PlanView.svelte';
  import BuildView from './BuildView.svelte';
  import VerifyView from './VerifyView.svelte';
  import ReviewView from './ReviewView.svelte';
  import ShipView from './ShipView.svelte';
  import PrSheet from './PrSheet.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import SetupView from './SetupView.svelte';

  const ThreadFlowMonitor = lazyComponent(() => import('./flows/ThreadFlowMonitor.svelte'));

  let { id, onback }: { id: string; onback: () => void } = $props();

  const d = $derived(factory.details[id] ?? null);
  const error = $derived(factory.detailErrors[id] ?? null);
  const gone = $derived(!!factory.gone[id]);
  let loading = $state(true);

  // First load, a resync refetch, and a 30 s poll only while the socket is
  // down; item events reach the store directly, which follows this item for as
  // long as the page shows it (also with no queue loaded, or in another workspace).
  $effect(() => {
    const itemId = id;
    const unwatch = factory.watch(itemId);
    const poll = liveQuery({
      run: async () => {
        const got = await factory.loadItem(itemId);
        loading = false;
        return got !== null;
      },
      on: [],
      fallbackMs: 30_000,
    });
    return () => {
      unwatch();
      poll.stop();
    };
  });

  /** The person's pick; null = follow the item (defaultView). */
  let picked = $state<ItemView | null>(null);
  const view = $derived<ItemView>(picked ?? (d ? defaultView(d) : 'spec'));
  /** A check to focus on Verify / a file to open on Build (from a link elsewhere). */
  let focusCheck = $state<string | null>(null);
  let focusFile = $state<string | null>(null);
  function go(v: ItemView): void {
    picked = v;
  }
  function goCheck(checkId: string): void {
    focusCheck = checkId;
    picked = 'verify';
  }
  function goFile(path: string): void {
    focusFile = path;
    picked = 'build';
  }

  const gate = $derived(d ? openGate(d) : null);
  let gateBusy = $state(false);
  let prSheet = $state(false);
  async function act(a: FactoryGateAction, answer?: string): Promise<void> {
    if (!d || !gate) return;
    // Opening a pull request always goes through its preview sheet (the
    // daemon refuses it as a gate action): show what is sent, then confirm.
    if (gate.kind === 'open_pr' && a.id === 'open_pr') {
      prSheet = true;
      return;
    }
    gateBusy = true;
    try {
      await resolveGate(d.id, gate.id, a, answer);
    } finally {
      gateBusy = false;
    }
  }

  const rows = $derived<RunStageRow[]>(
    d
      ? STAGES.map((s) => {
          const info = d.stage_info.find((x) => x.stage === s);
          const status = info?.status ?? d.stages.find((x) => x.stage === s)?.status ?? 'pending';
          const w = stageStatusWord(status, isFinished(d.state));
          const secs = info?.started_at ? (Date.parse(info.finished_at ?? d.updated_at) - Date.parse(info.started_at)) / 1000 : null;
          return { id: s, label: STAGE_LABEL[s], word: w.word, tone: w.tone, glyph: w.glyph, meta: secs != null && secs > 0 ? formatDuration(secs) : null, summary: info?.summary ?? null };
        })
      : [],
  );
  const lead = $derived<RunStageRow[]>(
    d?.result
      ? [{ id: 'result', label: 'Result', word: d.result.outcome === 'done' ? 'Finished' : d.result.outcome === 'failed' ? 'Failed' : 'Stopped', tone: d.result.outcome === 'done' ? 'success' : d.result.outcome === 'failed' ? 'danger' : '', glyph: d.result.outcome === 'done' ? 'success' : d.result.outcome === 'failed' ? 'failed' : 'idle', summary: (d.result.outcome === 'failed' && d.error) || plainText(d.result.summary) }]
      : [],
  );
  const word = $derived(d ? stateWord(d.state) : null);
  const trail = $derived(
    d
      ? [
          { id: 'setup', label: 'Setup', icon: 'sliders' as const, summary: [d.flow?.name ?? d.flow_name, d.config_changes?.length ? 'customized' : null].filter(Boolean).join(' · ') || 'Flow, models and limits' },
          ...(d.flow_run_id ? [{ id: 'run', label: 'Run details', icon: 'listCheck' as const, summary: 'Checklist, tasks, agents, findings' }] : []),
        ]
      : [],
  );
  const VIEW_NAME: Partial<Record<ItemView, string>> = { result: 'Result', setup: 'Setup', run: 'Run details' };

  const more = (): MenuItem[] => {
    if (!d) return [];
    const finished = isFinished(d.state);
    return [
      ...(d.state === 'paused' ? [{ label: 'Resume', icon: 'play', action: () => void controlItem(d, 'resume') }] : []),
      // A queued item has no run yet: the daemon starts it on `resume` and refuses a pause.
      ...(d.state === 'queued' ? [{ label: 'Start now', icon: 'play', action: () => void controlItem(d, 'resume', 'Started') }] : []),
      ...(d.state === 'queued' && !d.position ? [{ label: 'Add to the queue', icon: 'clock', action: () => void controlItem(d, 'queue') }] : []),
      ...(!finished && d.state !== 'paused' && d.state !== 'queued' ? [{ label: 'Pause', icon: 'pause', action: () => void controlItem(d, 'pause') }] : []),
      ...(!finished ? [{ label: 'Stop…', icon: 'stop', danger: true, action: () => void controlItem(d, 'stop') }] : []),
      { separator: true },
      { label: 'Rename…', icon: 'edit', action: () => void renameItem(d) },
      { label: 'Copy link', icon: 'link', action: () => void copyItemLink(d.id) },
      ...(finished ? [{ separator: true }, { label: 'Delete…', icon: 'trash', danger: true, action: () => void deleteItem(d).then((ok) => ok && onback()) }] : []),
    ];
  };

  // An item that was deleted elsewhere: say so once loaded.
  let wasLoaded = false;
  $effect(() => {
    if (d) wasLoaded = true;
    else if (gone && wasLoaded) untrack(onback);
  });
  const crumbs = $derived(viewport.isPhone ? [] : [{ label: 'Factory', onclick: onback }]);
</script>

<PageHeader title={d ? d.title : 'Work item'} subtitle={d ? `${d.key}${d.repo_name ? ` · ${d.repo_name}` : ''}` : undefined} {crumbs} {more}>
  {#snippet badge()}
    {#if word}<Badge tone={word.tone === 'danger' ? 'bad' : word.tone === 'warning' ? 'warn' : word.tone === 'success' ? 'ok' : 'neutral'} label={word.word} testid="item-state" />{/if}
  {/snippet}
  {#snippet actions()}
    {#if d && d.state === 'queued'}<button type="button" class="btn small primary" data-testid="item-start" onclick={() => void controlItem(d, 'resume', 'Started')}><Icon name="play" size={12} /> Start now</button>{/if}
  {/snippet}
</PageHeader>

<div class="item-body">
  {#if gone && !d}
    <EmptyState variant="page" icon="layers" title="This work item is gone" body="It was deleted, or it belongs to another workspace." actionLabel="Back to the queue" onaction={onback} />
  {:else}
    <LoadState what="the work item" variant="page" loading={loading && !d} {error} empty={!d} onretry={() => void factory.loadItem(id)}>
      {#if d}
        <div class="item-grid" class:agents-open={d.agents.some((a) => a.status !== 'done' && a.status !== 'failed')}>
          <aside class="col-rail" aria-label="Lifecycle and facts">
            <StageRail label="Lifecycle" {rows} {lead} {trail} value={view} onselect={(v) => go(v as ItemView)} orientation={viewport.isPhone ? 'horizontal' : 'vertical'} testid="stage-rail" />
            {#if !viewport.isPhone}
              <dl class="facts">
                <div><dt>Where</dt><dd class:mono={!!d.branch} dir={d.branch ? 'ltr' : undefined} title={d.branch ?? undefined}>{d.branch ? `On branch ${d.branch}` : d.state === 'queued' ? 'Gets its own branch' : 'In your checkout'}</dd></div>
                {#if d.flow?.name ?? d.flow_name}<div><dt>Flow</dt><dd title={d.flow?.name ?? d.flow_name}>{d.flow?.name ?? d.flow_name}</dd></div>{/if}
                <div><dt>Depth</dt><dd>{DEPTH_LABEL[d.depth]}</dd></div>
                <div><dt>Autonomy</dt><dd>{AUTONOMY_LABEL[d.autonomy]}</dd></div>
                {#if d.state !== 'queued'}<div><dt>Elapsed</dt><dd>{formatDuration(d.elapsed_secs)}</dd></div>{/if}
                {#if costLabel(d.cost)}<div><dt>Cost so far</dt><dd title={costTitle(d.cost)}>{costLabel(d.cost)}</dd></div>{/if}
              </dl>
            {/if}
          </aside>
          <section class="col-main" aria-label={VIEW_NAME[view] ?? STAGE_LABEL[view as FactoryStage]}>
            {#if d.state === 'queued' && view !== 'setup'}
              <Notice title={d.position ? 'Waiting in the queue.' : 'Not started.'} action={{ label: 'See the set-up', onclick: () => go('setup') }} testid="item-queued">{queueLine(d) ?? 'It waits until you start it.'}</Notice>
            {/if}
            {#if gate && gate.stage !== view}
              <GateCard {gate} variant="strip" jumpLabel={STAGE_LABEL[gate.stage]} onjump={() => go(gate.stage)} />
            {/if}
            {#if gate && gate.stage === view}
              <GateCard {gate} asker="Otto" busy={gateBusy} onaction={(a, ans) => void act(a as FactoryGateAction, ans)} />
            {/if}
            {#if view === 'result' && d.result}
              {@const retry = resultRetry(d)}
              {#snippet retryActions()}
                {#if retry}<button type="button" class="btn small primary" data-testid="result-retry" onclick={() => void controlItem(d, retry.action)}>{retry.label}</button>{/if}
              {/snippet}
              <ResultSummary result={d.result} error={d.error} actions={retry ? retryActions : undefined}>
                {#snippet links()}
                  {#if d.pr}<button type="button" class="btn small" onclick={() => d.pr && void openExternal(d.pr.url)}>Open pull request #{d.pr.number}</button>{/if}
                  {#if d.changes.files.length}<button type="button" class="btn small ghost" onclick={() => go('build')}>See the change</button>{/if}
                {/snippet}
              </ResultSummary>
            {:else if view === 'spec'}
              <SpecView item={d} oncheck={goCheck} />
            {:else if view === 'plan'}
              <PlanView item={d} />
            {:else if view === 'build'}
              <BuildView item={d} focus={focusFile} />
            {:else if view === 'verify'}
              <VerifyView item={d} focus={focusCheck} />
            {:else if view === 'review'}
              <ReviewView item={d} onfile={goFile} />
            {:else if view === 'ship'}
              <ShipView item={d} />
            {:else if view === 'setup'}
              <SetupView item={d} />
            {:else if view === 'run' && d.flow_run_id}
              <div class="run-details" data-testid="factory-run-details"><LazyMount lazy={ThreadFlowMonitor} what="the run details" variant="panel" props={{ runId: d.flow_run_id }} /></div>
            {/if}
          </section>
          <AgentsPane item={d} />
        </div>
      {/if}
    </LoadState>
  {/if}
</div>

{#if prSheet && d}<PrSheet item={d} onclose={() => (prSheet = false)} />{/if}

<style>
  .item-body {
    flex: 1;
    min-height: 0;
    overflow: auto;
    container-type: inline-size;
  }
  .item-grid {
    display: grid;
    grid-template-columns: 240px minmax(0, 1fr) auto;
    min-block-size: 100%;
  }
  .col-rail {
    padding: var(--sp-6) var(--sp-4);
    border-inline-end: 1px solid var(--separator);
    display: flex;
    flex-direction: column;
    gap: var(--sp-6);
  }
  .col-main {
    padding: var(--sp-6) var(--sp-7);
    display: flex;
    flex-direction: column;
    gap: var(--sp-6);
    min-inline-size: 0;
  }
  /* The monitor pads itself: line it up with the column. */
  .run-details {
    margin-inline: calc(-1 * var(--sp-6));
  }
  .facts {
    margin: 0;
    padding-block-start: var(--sp-5);
    border-block-start: 1px solid var(--separator);
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    font-size: var(--fs-s);
  }
  .facts div {
    display: flex;
    justify-content: space-between;
    gap: var(--sp-4);
    min-inline-size: 0;
  }
  .facts dt {
    color: var(--text-dim);
    flex: none;
  }
  .facts dd {
    margin: 0;
    text-align: end;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  @container (max-width: 900px) {
    .item-grid {
      grid-template-columns: minmax(0, 1fr);
    }
    .col-rail {
      border-inline-end: 0;
      border-block-end: 1px solid var(--separator);
      padding: var(--sp-4);
    }
    .col-main {
      padding: var(--sp-5) var(--sp-4);
    }
  }
</style>
