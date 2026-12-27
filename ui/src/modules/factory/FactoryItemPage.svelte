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
  import ResultSummary from '../../lib/components/run/ResultSummary.svelte';
  import { reportMarkdown, type RunGate, type RunStageRow } from '../../lib/components/run/runFormat';
  import { firstLine, leadLine, plainText } from '../../lib/plainText';
  import { shortenHomePath } from '../../lib/homePath';
  import { auth } from '../../lib/stores/auth.svelte';
  import Markdown from '../agents/conversation/Markdown.svelte'; // ui-guards: allow — shared chat markdown
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { pageLiveQuery } from '../../lib/pagePoll.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { openExternal } from '../../lib/external';
  import type { FactoryGateAction, FactoryStage } from '../../lib/api/types';
  import { factory } from './factoryStore.svelte';
  import { canEditIn, READ_ONLY } from './factoryAccess';
  import { controlItem, copyItemLink, deleteItem, renameItem, resolveGate, runAction } from './factoryActions';
  import { costLabel, costTitle, defaultView, formatDuration, isFinished, isGo, isHeld, itemWord, openGate, overLimit, queueLine, shownStages, startActions, stoppedLine, tokensLabel, tokensTitle, workTime, workTimeTitle, AUTONOMY_LABEL, DEPTH_LABEL, STAGE_LABEL, STAGES, type ItemView } from './factoryModel';
  import { attemptLine, earlyResults, nextPrRepo, picksRepos, stageAttempt, tasksDone, whyFailed } from './factoryRun';
  import { threadFlows } from './flows/threadFlowsStore.svelte';
  import AgentsPane from './AgentsPane.svelte';
  import SpecView from './SpecView.svelte';
  import PlanView from './PlanView.svelte';
  import BuildView from './BuildView.svelte';
  import VerifyView from './VerifyView.svelte';
  import ReviewView from './ReviewView.svelte';
  import ShipView from './ShipView.svelte';
  import PrSheet from './PrSheet.svelte';
  import AddRepositorySheet from './AddRepositorySheet.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import SetupView from './SetupView.svelte';

  const ThreadFlowMonitor = lazyComponent(() => import('./flows/ThreadFlowMonitor.svelte'));

  let { id, onback }: { id: string; onback: () => void } = $props();
  const pageActive = usePageActive();

  const d = $derived(factory.details[id] ?? null);
  const error = $derived(factory.detailErrors[id] ?? null);
  const gone = $derived(!!factory.gone[id]);
  const canEdit = $derived(!!d && canEditIn(d.workspace_id));
  /** The page's own width: the rail turns into one strip where two columns do not fit. */
  let width = $state(0);
  let height = $state(0);
  let body = $state<HTMLElement | null>(null);
  const strip = $derived(viewport.isPhone || (width > 0 && width < 640));
  let loading = $state(true);

  // First load, a resync refetch, and a 30 s poll only while the socket is
  // down; item events reach the store directly, which follows this item for as
  // long as the page shows it (also with no queue loaded, or in another workspace).
  $effect(() => {
    const itemId = id;
    const unwatch = factory.watch(itemId);
    const poll = pageLiveQuery({
      run: async () => {
        const got = await factory.loadItem(itemId);
        loading = false;
        return got !== null;
      },
      on: [],
      fallbackMs: 30_000,
    }, pageActive);
    return () => {
      unwatch();
      poll.stop();
    };
  });

  // The run behind it says more than the item: tries, reviewers, why a check
  // failed, what each task does. Live by its own events; the page works without it.
  const runId = $derived(d?.flow_run_id ?? null);
  const run = $derived(runId ? (threadFlows.snapshots[runId] ?? null) : null);
  $effect(() => {
    const r = runId;
    if (r) untrack(() => void threadFlows.loadRun(r));
  });

  // "Start now" says when it goes over the limit, also with no queue loaded.
  const waitsHere = $derived(canEdit && d?.state === 'queued' ? `${d.workspace_id} ${d.queue_reason ?? ''}` : null);
  $effect(() => {
    if (waitsHere) void factory.loadSlots(waitsHere.split(' ', 1)[0]);
  });
  const slots = $derived(d ? (factory.slots[d.workspace_id] ?? null) : null);
  const starts = $derived(d && canEdit ? startActions(d, slots) : []);
  const stopped = $derived(d ? stoppedLine(d, [auth.me?.display_name, auth.me?.username]) : null);

  /** The person's pick; null = follow the item (defaultView). */
  let picked = $state<ItemView | null>(null);
  const view = $derived<ItemView>(picked ?? (d ? defaultView(d) : 'spec'));
  /** A check to focus on Verify / a file to open on Build (from a link elsewhere). */
  let focusCheck = $state<string | null>(null);
  let focusFile = $state<string | null>(null);
  // Another view starts at its top, not where the last one was scrolled to.
  $effect(() => {
    void view;
    if (body) body.scrollTop = 0;
  });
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
  /** The check a gate is about: it opens in the table, with its output. */
  const gateCheck = $derived(gate?.ref?.type === 'check' ? (d?.checks.find((c) => c.id === gate.ref?.id) ?? null) : null);
  /** The gate, saying why it asks when the daemon left that out. */
  const shownGate = $derived.by<RunGate | null>(() => {
    if (!gate) return null;
    const why = gateCheck && gate.kind === 'check_decision' ? whyFailed(run, gateCheck.id) : null;
    const code = gateCheck?.command && gateCheck.exit_code != null ? `“${gateCheck.command}” ended with exit code ${gateCheck.exit_code}. Its output is below.` : '';
    // A body with the daemon's own analysis ("To fix: …") says more than the last run does.
    const body = why && !/^To fix:/m.test(gate.body) ? why : gate.body || code;
    return { ...gate, body };
  });
  /** "1 of 2", while more than one decision waits; the next one follows by itself. */
  const waiting = $derived(d?.gates.filter((g) => g.status === 'open').length ?? 0);
  let gateBusy = $state(false);
  /** The open pull request sheet's repository ('' = the run's only one). */
  let prSheet = $state<string | null>(null);
  let addRepo = $state(false);
  async function act(a: FactoryGateAction, answer?: string): Promise<void> {
    if (!d || !gate) return;
    // Opening a pull request always goes through its preview sheet (the
    // daemon refuses it as a gate action): show what is sent, then confirm.
    if (gate.kind === 'open_pr' && a.id === 'open_pr') {
      prSheet = nextPrRepo(d);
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
      ? shownStages({ ...d, stages: STAGES.map((s) => ({ stage: s, status: d.stage_info.find((x) => x.stage === s)?.status ?? d.stages.find((x) => x.stage === s)?.status ?? 'pending' })) }).map(({ stage, word: w }) => {
          const info = d.stage_info.find((x) => x.stage === stage);
          const secs = info?.active_secs ?? 0;
          const again = stageAttempt(run, d, stage);
          const early = stage === 'verify' && w.word === 'Not started' ? earlyResults(d.checks) : null;
          return {
            id: stage, label: STAGE_LABEL[stage], word: early ? (isFinished(d.state) ? 'Not finished' : 'Started') : w.word, tone: w.tone, glyph: early ? 'queued' : w.glyph, meta: secs > 0 ? formatDuration(secs) : null,
            summary: again ? attemptLine(again) : (early ?? (info?.summary ? leadLine(info.summary) : null)),
          };
        })
      : [],
  );
  const lead = $derived.by<RunStageRow[]>(() => {
    if (!d?.result) return [];
    const row = { id: 'result', label: 'Result' };
    if (d.result.outcome === 'failed') return [{ ...row, word: 'Failed', tone: 'danger', glyph: 'failed', summary: d.error || firstLine(plainText(reportMarkdown(d.result.summary))) }];
    if (d.result.outcome === 'stopped') return [{ ...row, word: 'Stopped', tone: '', glyph: 'idle', summary: stopped }];
    return [{ ...row, word: isFinished(d.state) ? 'Finished' : 'Ready', tone: 'success', glyph: 'success', summary: leadLine(reportMarkdown(d.result.summary)) }];
  });
  /** "Attempt 3 of 4, because …", with what it cost so far, on the stage it is in. */
  const again = $derived(d && !isFinished(d.state) && view === d.stage ? stageAttempt(run, d, d.stage) : null);
  /** What a stopped run got done. Its own report ends on a next step this page has another word for, and links a folder that is gone. */
  const leftBehind = $derived(
    d?.state === 'stopped'
      ? [tasksDone(run?.run.outcome?.tasks), d.branch && !d.folder ? `What was finished is on branch \`${d.branch}\`` : ''].filter(Boolean).map((s) => `${s}.`).join(' ')
      : '',
  );
  const word = $derived(d ? itemWord(d) : null);
  const trail = $derived(
    d
      ? [
          { id: 'setup', label: 'Setup', icon: 'sliders' as const, summary: [d.flow?.name ?? d.flow_name, d.config_changes?.length ? 'customized' : null].filter(Boolean).join(' · ') || 'Flow, models and limits' },
          ...(d.flow_run_id ? [{ id: 'run', label: 'Run details', icon: 'listCheck' as const, summary: 'Checklist, tasks, agents, findings' }] : []),
        ]
      : [],
  );
  const VIEW_NAME: Partial<Record<ItemView, string>> = { result: 'Result', setup: 'Setup', run: 'Run details' };

  /** A run grows only where each repository works on its own branch: its plan may add some, or it has several. */
  const canAddRepo = $derived(!!d?.flow_run_id && !isFinished(d.state) && !d.folder && !!d.branch && !d.config?.read_only && (picksRepos(d.config) || (run?.run.branches?.length ?? 0) > 1));
  const more = (): MenuItem[] => {
    if (!d) return [];
    const finished = isFinished(d.state);
    if (!canEdit) return [{ label: 'Copy link', icon: 'link', action: () => void copyItemLink(d.id) }];
    return [
      // An item with no run yet starts, moves or is held; the daemon refuses a pause.
      ...starts.map((a) => ({ label: a.label, title: a.hint, icon: ({ start: 'play', run_next: 'arrowUp', hold: 'pause', queue: 'clock', continue: 'play', resume: 'play', start_over: 'refresh' } as const)[a.id], action: () => void runAction(d, a) })),
      ...(!finished && d.state !== 'paused' && d.state !== 'queued' ? [{ label: 'Pause', icon: 'pause', action: () => void controlItem(d, 'pause') }] : []),
      ...(!finished ? [{ label: 'Stop…', icon: 'stop', danger: true, action: () => void controlItem(d, 'stop') }] : []),
      ...(canAddRepo ? [{ label: 'Add a repository…', icon: 'plus', action: () => { addRepo = true; } } as const] : []),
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
    {#if d}
      {#each starts.filter((a) => a.id !== 'hold' && !((a.id === 'continue' || a.id === 'start_over') && view === 'result') && !(a.id === 'start_over' && d.state === 'failed' && starts.length > 1) && !(a.id === 'resume' && gate)).toReversed() as a (a.id)}
        <button type="button" class="btn small" class:primary={isGo(a)} data-testid="item-{a.id}" title={a.hint} onclick={() => void runAction(d, a)}>{#if isGo(a)}<Icon name="play" size={12} />{/if}{a.label}</button>
      {/each}
    {/if}
  {/snippet}
</PageHeader>

<div class="item-body" bind:this={body} bind:clientWidth={width} bind:clientHeight={height} style:--body-h="{height}px">
  {#if gone && !d}
    <EmptyState variant="page" icon="layers" title="This work item is gone" body="It was deleted, or it belongs to another workspace." actionLabel="Back to the queue" onaction={onback} />
  {:else}
    <LoadState what="the work item" variant="page" loading={loading && !d} {error} empty={!d} onretry={() => void factory.loadItem(id)}>
      {#if d}
        <div class="item-grid" class:strip>
          <aside class="col-rail" aria-label="Lifecycle and facts">
            <StageRail label="Lifecycle" {rows} {lead} {trail} value={view} onselect={(v) => go(v as ItemView)} orientation={strip ? 'horizontal' : 'vertical'} testid="stage-rail" />
            {#if !strip}
              <dl class="facts">
                {#if d.folder}
                  <div><dt>Where</dt><dd title="Not in Git: agents change the files in {shortenHomePath(d.folder)} directly">Changes files directly</dd></div>
                {:else}
                  <div><dt>{d.branch ? 'Branch' : 'Where'}</dt><dd class:mono={!!d.branch} dir={d.branch ? 'ltr' : undefined} title={d.branch ?? undefined}>{d.branch ? d.branch : d.state === 'queued' ? 'Gets its own branch' : 'In your checkout'}</dd></div>
                {/if}
                {#if d.flow?.name ?? d.flow_name}<div><dt>Flow</dt><dd title={d.flow?.name ?? d.flow_name}>{d.flow?.name ?? d.flow_name}</dd></div>{/if}
                <div><dt>Depth</dt><dd>{DEPTH_LABEL[d.depth]}</dd></div>
                <div><dt>Autonomy</dt><dd>{AUTONOMY_LABEL[d.autonomy]}</dd></div>
                {#if d.active_secs}<div><dt>Since created</dt><dd>{formatDuration(d.elapsed_secs)}</dd></div>
                <div><dt>Agents’ time</dt><dd title={workTimeTitle(d)}>{workTime(d)}</dd></div>{/if}
                {#if d.expected_secs && !isFinished(d.state)}<div><dt>Expected time</dt><dd title="How long a run like this should work. It stops nothing.">{formatDuration(d.expected_secs)}</dd></div>{/if}
                {#if tokensLabel(d.spent)}<div><dt>Tokens</dt><dd title={tokensTitle(d.spent)} data-testid="item-tokens">{tokensLabel(d.spent)}</dd></div>{/if}
                {#if costLabel(d.cost)}<div><dt>Cost so far</dt><dd title={costTitle(d.cost)}>{costLabel(d.cost)}</dd></div>{/if}
                {#if !canEdit}<div><dt>Your access</dt><dd title={READ_ONLY}>Read-only</dd></div>{/if}
              </dl>
            {/if}
          </aside>
          <section class="col-main" aria-label={VIEW_NAME[view] ?? STAGE_LABEL[view as FactoryStage]}>
            {#if d.state === 'queued' && view !== 'setup'}
              <Notice title={isHeld(d) ? 'On hold.' : d.position ? 'Waiting in the queue.' : 'Starting.'} action={{ label: 'See the set-up', onclick: () => go('setup') }} testid="item-queued">{isHeld(d) ? 'It waits until you start it or put it in the queue.' : (queueLine(d, slots) ?? '')}{#if d.position && canEdit && overLimit(slots)}. Start now would go over that limit.{/if}</Notice>
            {/if}
            {#if again}
              <p class="again" dir="auto" data-testid="stage-attempt">{attemptLine(again)}.{#if costLabel(d.cost)}{' '}<span title={costTitle(d.cost)}>{costLabel(d.cost)} so far.</span>{/if}</p>
            {/if}
            {#if gate && gate.stage !== view}
              <GateCard {gate} variant="strip" jumpLabel={STAGE_LABEL[gate.stage]} onjump={() => go(gate.stage)} />
            {/if}
            {#if shownGate && gate?.stage === view}
              <GateCard gate={shownGate} count={waiting > 1 ? `1 of ${waiting}` : null} asker="Otto" busy={gateBusy} readonly={canEdit ? null : READ_ONLY} onaction={(a, ans) => void act(a as FactoryGateAction, ans)} />
            {/if}
            {#if view === 'result' && d.result}
              {@const next = starts.filter((a) => a.id === 'continue' || a.id === 'start_over')}
              {#snippet retryActions()}
                {#each next as a, i (a.id)}<button type="button" class="btn small" class:primary={i === 0} data-testid="result-{a.id}" title={a.hint} onclick={() => { picked = null; void runAction(d, a); }}>{#if isGo(a)}<Icon name="play" size={12} />{/if}{a.label}</button>{/each}
                {#if !d.flow_run_id && canEdit && d.state !== 'stopped'}<button type="button" class="btn small" onclick={() => go('setup')}>Change the set-up</button>{/if}
              {/snippet}
              {#snippet report(md: string)}<Markdown {md} small emoji={false} />{/snippet}
              <ResultSummary waiting={!isFinished(d.state)} result={d.result.outcome === 'stopped' ? { ...d.result, summary: leftBehind } : d.result} error={stopped ?? d.error} actions={next.length ? retryActions : undefined} {report}>
                {#snippet links()}
                  {#if d.pr}<button type="button" class="btn small" onclick={() => d.pr && void openExternal(d.pr.url)}>Open pull request #{d.pr.number}</button>{/if}
                  {#if d.changes.files.length}<button type="button" class="btn small ghost" onclick={() => go('build')}>See the change</button>{/if}
                {/snippet}
              </ResultSummary>
            {:else if view === 'spec'}
              <SpecView item={d} oncheck={goCheck} />
            {:else if view === 'plan'}
              <PlanView item={d} {run} />
            {:else if view === 'build'}
              <BuildView item={d} {run} focus={focusFile} />
            {:else if view === 'verify'}
              <VerifyView item={d} {run} focus={focusCheck} open={gateCheck?.id ?? null} />
            {:else if view === 'review'}
              <ReviewView item={d} {run} onfile={goFile} />
            {:else if view === 'ship'}
              <ShipView item={d} {run} {canEdit} onopen={(repo) => (prSheet = repo)} />
            {:else if view === 'setup'}
              <SetupView item={d} {canEdit} />
            {:else if view === 'run' && d.flow_run_id}
              <div class="run-details" data-testid="factory-run-details"><LazyMount lazy={ThreadFlowMonitor} what="the run details" variant="panel" props={{ runId: d.flow_run_id }} /></div>
            {/if}
          </section>
          <AgentsPane item={d} {canEdit} />
        </div>
      {/if}
    </LoadState>
  {/if}
</div>

{#if prSheet !== null && d}<PrSheet item={d} repo={prSheet} onclose={() => (prSheet = null)} />{/if}
{#if addRepo && d}<AddRepositorySheet item={d} onclose={() => (addRepo = false)} />{/if}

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
  /* The stages stay in reach beside long content, and scroll on their own. */
  .col-rail {
    position: sticky;
    inset-block-start: 0;
    box-sizing: border-box;
    block-size: var(--body-h);
    overflow-y: auto;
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
  .strip .run-details {
    margin-inline: calc(-1 * var(--sp-4));
  }
  .again {
    margin: 0;
    font-size: var(--fs-m);
    color: var(--text-dim);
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
  /* Not wide enough for three columns: the agents go under the content, and
     the stages stay beside it, so the content starts at the top. */
  @container (max-width: 1000px) {
    .item-grid {
      grid-template-columns: 208px minmax(0, 1fr);
      grid-template-rows: 1fr auto;
    }
    .col-rail {
      grid-row: 1 / span 2;
    }
    .col-main {
      padding: var(--sp-6) var(--sp-5);
    }
  }
  /* A phone, or a narrow window: one column under a strip of stages. */
  .item-grid.strip {
    grid-template-columns: minmax(0, 1fr);
    grid-template-rows: auto 1fr auto;
  }
  .strip .col-rail {
    position: static;
    block-size: auto;
    grid-row: auto;
    border-inline-end: 0;
    border-block-end: 1px solid var(--separator);
    padding: var(--sp-4);
  }
  .strip .col-main {
    padding: var(--sp-5) var(--sp-4);
  }
</style>
