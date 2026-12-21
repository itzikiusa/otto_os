<script lang="ts">
  // The build page (CI/CD DESIGN §3): the facts row (status, the build picker,
  // version, duration, who, branch and commit; the parameters behind one chip
  // — on a phone the row folds to status, number and version), the input
  // step banner (and its dialog), the stage graph (parallel branches stacked, scrolling
  // sideways), then Log · Tests · Artefacts · Changes and the registered tabs
  // (buildTabs.ts: Environments, History). A failed build opens on its failing
  // stage's log (the console picks the stage).
  import { untrack, type Snippet } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import StatusBadge from '../../../lib/components/StatusBadge.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { now } from '../../../lib/stores/now.svelte';
  import { toastError } from '../../../lib/toastError';
  import { jenkinsApi } from '../../../lib/api/jenkins';
  import type { JenkinsBuildFacts, JenkinsBuildSummary, JenkinsBuildViewExt, JenkinsStage } from '../../../lib/api/types';
  import { rel } from '../../../lib/stores/now.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { buildHint, buildLabel, pickerBuilds, versionText, type PickFilter } from './buildFacts';
  import { buildTabs } from './buildTabs';
  import { formatBytes, streamArtifactDownload } from './artifactDownload';
  import StageGraph from './StageGraph.svelte';
  import BuildLog from './BuildLog.svelte';
  import FailureStageLog from './FailureStageLog.svelte';
  import { buildStem, logApi } from './log/logApi';
  import type { BuildReference } from './buildRevision';
  import { getLogView, logViewKey } from './log/logViewState.svelte';
  import InputBanner from './input/InputBanner.svelte';
  import InputCard from './input/InputCard.svelte';
  import { answeredText, type BuildInputs } from './input/buildInputs.svelte';
  import { buildStatus, checkoutGroups, durationText, endedDeployCount, stageLocations, stagePauses, stageStatus } from './jenkinsModel';
  import { registry } from '../../../lib/commands.svelte';
  import { router } from '../../../lib/router.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { getJenkinsViewState, setJenkinsViewState, type JenkinsBuildTab } from './jenkinsViewState';
  import CiFailureTriageCard from '../CiFailureTriageCard.svelte';
  import CiArtifactProvenanceCard from '../CiArtifactProvenanceCard.svelte';
  import BuildInsights from './BuildInsights.svelte';
  import {
    compareJenkinsFailuresAgainstHistory,
    isolateJenkinsStageFailures,
    provenanceFromJenkinsArtifact,
    type ArtifactProvenance,
  } from '../ciAnalysisModel';
  import type { AssertionRevisionTarget } from '../p5InsightsModel';
  import { provenanceLedger } from '../provenanceLedger.svelte';

  interface Props {
    controller: string;
    controllerName?: string;
    controllerWorkspace?: string;
    oninspect?: () => void;
    /** The header shown is the daemon's saved copy; Jenkins' answer is on its way. */
    refreshing?: boolean;
    job: string;
    builds: JenkinsBuildSummary[];
    /** The job's newest cached builds (history): the picker's rows. */
    recent?: JenkinsBuildFacts[];
    /** This build's cached facts (version, who started it). */
    facts?: JenkinsBuildFacts;
    /** The build's input steps: the approval banner, the log's card and the dialog. */
    inputs?: BuildInputs;
    /** Phone: the build's primary action, first in the log's bottom bar. */
    phoneAction?: Snippet;
    view: JenkinsBuildViewExt;
    /** The stage whose log is shown; null = the whole log. */
    stage: JenkinsStage | null;
    onstage: (s: JenkinsStage | null) => void;
    onpick: (number: number) => void;
    /** The build's page in Jenkins. */
    buildUrl: string;
    /** Controlled build detail tab (persisted across module switches by JenkinsConsole). */
    tab?: JenkinsBuildTab;
    ontab?: (t: JenkinsBuildTab) => void;
    /** "Diagnose with an agent" (a failed or unstable build). */
    ondiagnose?: () => void;
    /** Targeted retry for stages without replacing the build or log. */
    onretrystages?: () => void;
    stagesRetrying?: boolean;
    /** Targeted retry / on-demand loading for JUnit test results. */
    onretrytests?: () => void;
    testsLoading?: boolean;
    onmoretests?: () => void;
    testsLoadingMore?: boolean;
    /** On-demand loading / retry for artefacts and change sets. */
    extrasLoading?: boolean;
    extrasError?: string;
    onretryextras?: () => void;
  }
  let {
    controller, controllerName, controllerWorkspace, oninspect,
    job,
    builds,
    recent = [],
    facts,
    inputs,
    phoneAction,
    view,
    stage,
    onstage,
    onpick,
    buildUrl,
    tab: controlledTab,
    ontab,
    ondiagnose,
    onretrystages,
    stagesRetrying = false,
    onretrytests,
    testsLoading = false,
    onmoretests,
    testsLoadingMore = false,
    extrasLoading = false,
    extrasError = '',
    onretryextras,
    refreshing = false,
  }: Props = $props();

  type Tab = JenkinsBuildTab;
  let localTab = $state<Tab>('log');
  const tab = $derived<Tab>(controlledTab ?? localTab);
  function setTab(next: Tab): void {
    localTab = next;
    ontab?.(next);
  }
  const d = $derived(view.detail);
  const st = $derived(inputs?.pending.length ? { key: 'waiting', label: 'Waiting for input', tone: 'warning' as const } : buildStatus(d));
  const elapsed = $derived(d.building ? Math.max(0, now() - d.timestamp) : d.duration_ms);
  const tests = $derived(view.tests);
  const changes = $derived(checkoutGroups(d.changes));
  const locations = $derived(stageLocations(view.stages.stages));
  const failureIsolation = $derived(isolateJenkinsStageFailures(view.stages.stages, tests));
  const rerunAdvisory = $derived(
    compareJenkinsFailuresAgainstHistory(d.number, d.revision, d.branch, failureIsolation, recent),
  );
  const p5Binding = $derived({
    buildId: `${job}#${d.number}`,
    // Never invent a synthetic `build-N` SHA when Jenkins omits revision (OT-25.07).
    revision: d.revision?.trim() ?? '',
    attempt: d.number,
    provider: 'jenkins' as const,
  });
  const artifactProvenance = $derived.by(() => {
    const map = new Map<string, ArtifactProvenance>();
    for (const a of d.artifacts) {
      map.set(a.relative_path, provenanceFromJenkinsArtifact(controller, job, d, a, tests, undefined, buildUrl));
    }
    return map;
  });
  $effect(() => {
    const list = [...artifactProvenance.values()];
    if (list.length > 0) untrack(() => provenanceLedger.record(list));
  });
  let openProvPath = $state<string | null>(null);
  const selection = $derived(stage ? locations.get(stage.id)?.path ?? stage.name : 'Whole build');
  let graphOpen = $state(false);
  let expandedFailure = $state('');
  function testLocation(blocks?: string[]) {
    if (!graphView || !blocks?.length) return;
    const matches = blocks.flatMap((id) => locations.get(id) ?? []).sort((a, b) => b.depth - a.depth);
    if (matches[1]?.depth === matches[0]?.depth) return;
    return matches[0];
  }
  const Revision = lazyComponent(() => import('./BuildRevision.svelte'));
  let revision = $state.raw<BuildReference | null>(null);
  let log = $state.raw<ReturnType<typeof BuildLog> | undefined>();
  function closeRevision() {
    if (revision?.anchor) log?.restorePosition(revision.anchor);
    revision = null;
  }
  let inspectButton = $state<HTMLButtonElement | null>(null);
  const canInspect = $derived(!!d.revision && !d.building && (d.result === 'FAILURE' || d.result === 'UNSTABLE') && auth.can('git', 'view'));
  $effect(() => {
    const button = inspectButton;
    if (!button || !canInspect || revision || router.module !== 'ci') return;
    const owner = controller, path = job, build = d.number, commit = d.revision;
    // A delayed palette action must never follow a changed job or a newer build.
    let current = true;
    const remove = registry.register('jenkins-build-change', [{
      id: 'ci.jenkins-view-change', title: `View change for build #${build}`, group: 'CI/CD',
      keywords: 'jenkins failed unstable commit diff revision',
      run: () => {
        if (!current || !canInspect || revision || router.module !== 'ci' || router.pendingTarget ||
          controller !== owner || job !== path || d.number !== build || d.revision !== commit ||
          !button.isConnected || !button.getClientRects().length) return;
        inspectRevision();
      },
    }]);
    return () => { current = false; remove(); };
  });
  function inspectRevision(assertion?: AssertionRevisionTarget) {
    // Keep this detail visible if the window narrows while the sheet is open.
    oninspect?.();
    const position = tab === 'log' ? getLogView(logViewKey(controller, job, d.number)).anchor : null;
    revision = {
      controller, controllerName: controllerName ?? controller, workspace: controllerWorkspace,
      job, number: d.number, revision: d.revision ?? '', branch: d.branch,
      failed: [...locations.values()].filter(x => x.stage.status === 'failed').map(x => x.path),
      stage: selection, anchor: position ?? undefined, origin,
      assertion: assertion
        ? { path: assertion.path, line: assertion.line, column: assertion.column, message: assertion.message }
        : undefined,
    };
  }
  $effect(() => {
    if (revision && (revision.controller !== controller || revision.number !== d.number ||
      revision.job !== job || revision.revision !== (d.revision ?? ''))) revision = null;
  });
  const InputDialog = lazyComponent(() => import('./input/InputDialog.svelte'));
  const extras = buildTabs.map((t) => ({ ...t, lazy: lazyComponent(t.load) }));
  // Ended "deploy…" stages, parallel branches too: the Environments tab reads git again when one ends.
  const deploysEnded = $derived(endedDeployCount(view.stages.stages));
  const shownExtras = $derived(extras.filter((t) => !t.show || t.show(controller, job)));
  const extra = $derived(shownExtras.find((t) => t.id === tab));
  const tabs = $derived([
    { id: 'log' as Tab, label: 'Log' },
    { id: 'tests' as Tab, label: 'Tests', count: tests ? (tests.failed ? `${tests.failed} failed` : tests.passed) : undefined },
    { id: 'artefacts' as Tab, label: 'Artefacts', count: d.artifacts.length || undefined },
    { id: 'changes' as Tab, label: 'Changes', count: changes.length || undefined },
    ...shownExtras.map((t) => ({ id: t.id, label: t.label })),
  ]);
  const version = $derived(versionText(facts ?? d));
  const who = $derived(facts?.started_by ?? d.causes[0]);
  /** A Rebuild or Replay says so beside who started it ("Replayed #12"). */
  const origin = $derived(d.causes.find((c) => /^(Rebuilt|Replayed) #\d+$/.test(c)));
  /** Phone: the facts row folds to status, number and version. */
  let factsOpen = $state(false);
  const folded = $derived(viewport.isPhone && !factsOpen);
  const graphView = $derived(view.stages.source === 'graph_view');
  /** What the approval dialog shows is being approved (what this page already holds). */
  const approvalFacts = $derived.by(() => {
    const top = stagePauses(view.stages.stages).before;
    const done = top.filter((s) => s.status === 'success').length;
    const branch = (d.branch ?? '').replace(/^refs\/remotes\/origin\//, '');
    return [
      { label: 'Version', value: version ?? '' },
      { label: 'Branch', value: [branch, d.revision?.slice(0, 7)].filter(Boolean).join(' @ ') },
      { label: 'Before this step', value: [top.length ? `${done} of ${top.length} stages passed` : '', tests ? `${tests.passed + tests.failed + tests.skipped} tests, ${tests.failed} failed` : ''].filter(Boolean).join(' · ') },
    ].filter((f) => f.value);
  });
  const shownParams = $derived(d.parameters.map((p) => `${p.name}=${p.secret ? '••• (set)' : String(p.value ?? '')}`));

  function pickStage(s: JenkinsStage): void {
    setTab('log');
    onstage(s);
  }

  /** The build picker (DESIGN §3, mockup 3b): the last builds with result,
   *  version, who, when and duration; All / Failed / Succeeded; a link to
   *  History. The shared menu (clamped, scrolls, a sheet on the phone). */
  let pickFilter = $state<PickFilter>('all');
  function pickBuild(e: MouseEvent): void {
    const anchor = e.currentTarget as HTMLElement;
    const show = () => {
      const filters: { id: PickFilter; label: string }[] = [
        { id: 'all', label: 'All builds' },
        { id: 'failure', label: 'Failed' },
        { id: 'success', label: 'Succeeded' },
      ];
      const head = filters.map((f) => ({ label: f.label, checked: pickFilter === f.id, pinned: true, action: () => { pickFilter = f.id; queueMicrotask(show); } }));
      const rows = recent.length
        ? pickerBuilds(recent, pickFilter).map((b) => ({ label: buildLabel(b), hint: buildHint(b, (ms) => rel(ms, { compact: true })), checked: b.number === d.number, action: () => (b.number !== d.number ? onpick(b.number) : undefined) }))
        : (builds.some((b) => b.number === d.number) ? builds : [d, ...builds]).map((b) => ({ label: `#${b.number} · ${buildStatus(b).label}`, checked: b.number === d.number, action: () => (b.number !== d.number ? onpick(b.number) : undefined) }));
      const tail = shownExtras.some((t) => t.id === 'history') ? [{ separator: true, pinned: true }, { label: 'Open full history', icon: 'clock', pinned: true, action: () => setTab('history') }] : [];
      ctxMenu.showAt(anchor, [...head, { separator: true, pinned: true }, ...(rows.length ? rows : [{ label: 'No builds match', disabled: true }]), ...tail], { filter: rows.length > 8, filterPlaceholder: 'Find a build', wide: true });
    };
    show();
  }

  /** Kept scroll of the Tests, Artefacts and Changes tabs (per connection). */
  function keepScroll(node: HTMLElement, t: JenkinsBuildTab) {
    node.scrollTop = getJenkinsViewState(controller)?.tabScroll[t] ?? 0;
    const save = () => setJenkinsViewState(controller, { tabScroll: { ...getJenkinsViewState(controller)?.tabScroll, [t]: node.scrollTop } });
    node.addEventListener('scroll', save, { passive: true });
    return { destroy: () => node.removeEventListener('scroll', save) };
  }

  function showParams(e: MouseEvent): void {
    ctxMenu.show(e, shownParams.map((p, i) => ({ label: p, title: p, action: () => void copyWithToast(String(d.parameters[i].secret ? '' : (d.parameters[i].value ?? '')), d.parameters[i].name), disabled: d.parameters[i].secret })));
  }

  interface ActiveDownload {
    ac: AbortController;
    loaded: number;
    total: number | null;
  }
  const activeDownloads = new SvelteMap<string, ActiveDownload>();
  const buildKey = $derived(`${controller}|${job}|${d.number}`);

  $effect(() => {
    void buildKey;
    return () => {
      untrack(() => {
        for (const dl of activeDownloads.values()) dl.ac.abort();
        activeDownloads.clear();
      });
    };
  });

  function cancelDownload(relativePath: string): void {
    const dl = activeDownloads.get(relativePath);
    if (!dl) return;
    dl.ac.abort();
    activeDownloads.delete(relativePath);
  }

  async function download(a: { file_name: string; relative_path: string }): Promise<void> {
    if (activeDownloads.has(a.relative_path)) return;
    const ac = new AbortController();
    const key = a.relative_path;
    const myBuildKey = buildKey;
    activeDownloads.set(key, { ac, loaded: 0, total: null });
    try {
      await streamArtifactDownload(
        jenkinsApi.artifactPath(controller, job, d.number, a.relative_path),
        a.file_name,
        ac.signal,
        (p) => {
          if (buildKey !== myBuildKey) return;
          const cur = activeDownloads.get(key);
          if (cur && cur.ac === ac) {
            activeDownloads.set(key, { ac, loaded: p.loaded, total: p.total });
          }
        },
      );
    } catch (e) {
      if (!ac.signal.aborted) toastError(`Couldn’t download ${a.file_name}`, e);
    } finally {
      if (activeDownloads.get(key)?.ac === ac) activeDownloads.delete(key);
    }
  }
</script>

{#snippet inputCard(d: Record<string, unknown>)}
  {@const step = inputs?.pending.find((s) => s.message === d.message) ?? inputs?.pending[0]}
  <InputCard message={String(d.message ?? 'Input requested')} waiting={!answeredText(d)} production={step?.production} answered={answeredText(d)} onreview={step ? () => inputs?.review(step.id) : undefined} />
{/snippet}
{#if inputs?.open && InputDialog.component}
  <InputDialog.component controller={inputs.ctrl()} {job} number={d.number} inputId={inputs.open} facts={approvalFacts} canAnswer={auth.can('ci', 'edit')} onclose={() => inputs && (inputs.open = null)} onanswered={() => inputs?.answered()} />
{/if}

{#if revision && Revision.component}
  <Revision.component reference={revision} onclose={closeRevision} />
{/if}

<div class="build" data-testid="jk-build" data-number={d.number} data-result={st.key}>
  <div class="head">
    <StatusBadge status={st} testid="jk-build-status" />
    <button type="button" class="btn small ghost num" aria-haspopup="menu" aria-label="Build #{d.number}: pick another build" title="Pick a build" onclick={pickBuild} data-testid="jk-build-pick">#{d.number}<Icon name="chevronDown" size={12} /></button>
    {#if version}<span class="version mono" title={d.display_name} data-testid="jk-build-version">{version}</span>{/if}
    {#if refreshing}<span class="meta" title="Showing what Otto read before while it asks Jenkins for the latest" data-testid="jk-build-refreshing">refreshing…</span>{/if}
    {#if viewport.isPhone}
      <button type="button" class="icon-btn" aria-expanded={factsOpen} aria-label={factsOpen ? 'Fewer details' : 'More details'} title={factsOpen ? 'Fewer details' : 'More details'} onclick={() => (factsOpen = !factsOpen)}><Icon name="info" size={14} /></button>
    {/if}
    {#if !folded}
    <span class="meta" title="Duration">{durationText(elapsed)}{d.building && d.estimated_duration_ms > 0 ? ` of about ${durationText(d.estimated_duration_ms)}` : ''}</span>
    {#if who}<span class="meta" title={d.causes.join(' · ')}><Icon name="user" size={12} /> {who}{origin && origin !== who ? ` · ${origin}` : ''}</span>{/if}
    {#if d.branch || d.revision}
      <span class="meta mono" title={d.revision}>
        <Icon name="branch" size={12} /> {(d.branch ?? '').replace(/^refs\/remotes\/origin\//, '')}{d.revision ? ` @ ${d.revision.slice(0, 8)}` : ''}
        {#if d.revision}
          <button type="button" class="icon-btn" onclick={() => void copyWithToast(d.revision!, 'commit SHA')} aria-label="Copy commit SHA" title="Copy commit SHA {d.revision}"><Icon name="copy" size={12} /></button>
        {/if}
      </span>
    {/if}
    {#if shownParams.length === 1}
      <Badge variant="outline" label={shownParams[0]} title={shownParams[0]} />
    {:else if shownParams.length > 1}
      <button type="button" class="btn small ghost" aria-haspopup="menu" onclick={showParams} data-testid="jk-build-params">{shownParams.length} parameters<Icon name="chevronDown" size={12} /></button>
    {/if}
    {/if}
    {#if canInspect}
      <button bind:this={inspectButton} type="button" class="btn small ghost" onclick={() => inspectRevision()} title="Inspect the exact revision for build #{d.number}">View change</button>
      {#if revision && !Revision.component}
        <LoadState what="the change" loading={!Revision.error} error={Revision.error} empty variant="compact" onretry={() => Revision.retry()} />
      {/if}
    {/if}
    {#if ondiagnose && !d.building && (d.result === 'FAILURE' || d.result === 'UNSTABLE')}
      <button type="button" class="btn small diag" onclick={ondiagnose} data-testid="jk-diagnose-btn"><Icon name="assistant" size={12} />Diagnose with an agent…</button>
    {/if}
  </div>

  {#if inputs?.pending.length}
    <InputBanner inputs={inputs.pending} primary={viewport.isPhone || !auth.can('ci', 'edit')} onreview={(id) => inputs?.review(id)} />
  {:else if inputs?.done.length}
    <ul class="answered" data-testid="jk-input-answered">
      {#each inputs.done as a, i (i)}
        <li>
          <Icon name={a.outcome === 'approved' ? 'check' : 'x'} size={12} />
          {a.outcome === 'approved' ? 'Approved' : 'Rejected'} by <strong title={a.by_id}>{a.by}</strong> · {rel(a.at_ms)}{a.stage ? ` · ${a.stage}` : ''}
        </li>
      {/each}
    </ul>
  {/if}

  {#if view.stages_error}
    <div class="part-error" data-testid="jk-stages-error">
      <LoadState variant="compact" what="the stages" loading={stagesRetrying} error={stagesRetrying ? '' : view.stages_error} onretry={onretrystages} empty />
    </div>
  {:else if view.stages.source === 'none'}
    <p class="notice">This controller has neither Pipeline Graph View nor Stage View, so Otto shows the console only.</p>
  {:else if view.stages.stages.length > 0}
    <!-- A stage's own log is Graph View's: with Stage View only the boxes are not buttons. -->
    {#if viewport.isPhone}
      <button type="button" class="btn ghost graph-toggle" aria-expanded={graphOpen} onclick={() => (graphOpen = !graphOpen)}>
        <Icon name={graphOpen ? 'chevronDown' : 'chevronRight'} size={14} />
        <span class="grow">{selection}</span>
        <span>{stage ? stageStatus(stage.status).label : 'Stages'}</span>
      </button>
    {/if}
    {#if !viewport.isPhone || graphOpen}
      <StageGraph stages={view.stages.stages} selected={stage?.id ?? null} onselect={graphView ? pickStage : undefined} />
    {/if}
  {/if}

  {#if !d.building && failureIsolation.actionable_count > 0}
    <CiFailureTriageCard
      isolation={failureIsolation}
      advisory={rerunAdvisory}
      onselectjob={graphView
        ? (stageId) => {
            const found = locations.get(stageId)?.stage;
            if (found) pickStage(found);
          }
        : undefined}
      oninvestigate={ondiagnose ? () => ondiagnose() : undefined}
    />
  {/if}

  <BuildInsights
    {p5Binding}
    {view}
    {controller}
    {job}
    {inputs}
    {recent}
    {facts}
    {canInspect}
    {inspectRevision}
  />

  <div class="tabs-row">
    <Tabs label="Build details" {tabs} value={tab} onchange={setTab} idBase="jk-build" />
  </div>

  <div class="panel" role="tabpanel" id="jk-build-panel-{tab}" aria-labelledby="jk-build-tab-{tab}">
    {#if tab === 'log'}
      {#key `${controller}|${job}|${d.number}`}
        <BuildLog
          bind:this={log}
          source={{
            key: logViewKey(controller, job, d.number),
            api: logApi(controller, job, d.number),
            stem: buildStem(job, d.number),
            open: { label: 'Open in Jenkins', url: `${buildUrl}console` },
            binding: p5Binding,
          }}
          {stage}
          inputCard={inputs ? inputCard : undefined}
          {phoneAction}
          paused={!!inputs?.pending.length}
        />
      {/key}
    {:else if tab === 'tests'}
      <div class="scroll" use:keepScroll={'tests'} data-testid="jk-tests">
        {#if view.tests_error}
          <div class="part-error" data-testid="jk-tests-error">
            <LoadState variant="compact" what="the test results" loading={testsLoading} error={testsLoading ? '' : view.tests_error} onretry={onretrytests} empty />
          </div>
        {:else if !tests}
          {#if testsLoading}
            <div class="part-error">
              <LoadState variant="compact" what="the test results" loading empty rows={3} />
            </div>
          {:else}
            <p class="none">This build recorded no test results.</p>
          {/if}
        {:else}
          <p class="sum">All stages · {tests.passed} passed · {tests.failed} failed · {tests.skipped} skipped</p>
          {#if testsLoading && tests.failures.length === 0}
            <div class="part-error">
              <LoadState variant="compact" what="failed test details" loading empty rows={3} />
            </div>
          {:else}
            <!-- By index: the same case fails in several parallel or matrix branches. -->
            {#each tests.failures as f, i (i)}
              {@const source = testLocation(f.enclosing_blocks)}
              <div class="fail">
                {#if source}
                  {@const key = JSON.stringify([controller, job, d.number, i, source.stage.id])}
                  {@const open = key === expandedFailure}
                  <button type="button" class="btn small link stage-source" aria-expanded={open} onclick={() => expandedFailure = open ? '' : key}>
                    {source.path} · {open ? 'Hide log' : 'View log'}
                  </button>
                  {#if open}
                    <FailureStageLog {controller} {job} number={d.number} node={source.stage.id} />
                  {/if}
                {/if}
                <div class="fail-name"><Icon name="x" size={12} /> <span class="mono">{f.class_name}.{f.name}</span></div>
                {#if f.error}<pre class="mono">{f.error}</pre>{/if}
              </div>
            {/each}
            {#if tests.next_suite_offset !== undefined && onmoretests}
              <div class="more-row">
                <button type="button" class="btn small" disabled={testsLoadingMore} onclick={onmoretests} data-testid="jk-tests-more">
                  {testsLoadingMore ? 'Scanning more suites…' : 'Scan more test suites'}
                </button>
                <span class="meta">Showing {tests.failures.length} of {tests.failed} failed</span>
              </div>
            {:else if tests.truncated && tests.failures.length < tests.failed}
              <p class="notice">Showing the first {tests.failures.length} of {tests.failed} failed tests.</p>
            {/if}
          {/if}
        {/if}
      </div>
    {:else if tab === 'artefacts'}
      <div class="scroll" use:keepScroll={'artefacts'} data-testid="jk-artefacts">
        {#if extrasError && d.extras_loaded === false}
          <div class="part-error">
            <LoadState variant="compact" what="the artefacts" error={extrasError} onretry={onretryextras} empty />
          </div>
        {:else if extrasLoading && d.extras_loaded === false}
          <div class="part-error">
            <LoadState variant="compact" what="the artefacts" loading empty rows={3} />
          </div>
        {:else if d.artifacts.length === 0}
          <p class="none">This build archived no artefacts.</p>
        {:else}
          <ul class="list">
            {#each d.artifacts as a (a.relative_path)}
              {@const dl = activeDownloads.get(a.relative_path)}
              {@const prov = artifactProvenance.get(a.relative_path)}
              {@const chain = prov ? provenanceLedger.trace(prov) : null}
              {@const showProv = openProvPath === a.relative_path || chain?.integrity_status === 'substituted'}
              <li class="jk-art">
                <div class="jk-art-row">
                  <Icon name="file" size={14} />
                  <span class="mono grow">{a.relative_path}</span>
                  {#if prov}
                    <button
                      type="button"
                      class="btn small ghost"
                      aria-expanded={showProv}
                      onclick={() => (openProvPath = openProvPath === a.relative_path ? null : a.relative_path)}
                      data-testid="jk-artifact-provenance-btn"
                    >
                      {showProv ? 'Hide provenance' : 'Provenance'}
                    </button>
                  {/if}
                  {#if dl}
                    <span class="meta mono">
                      {#if dl.total && dl.total > 0}
                        {Math.min(100, Math.round((dl.loaded / dl.total) * 100))}% · {formatBytes(dl.loaded)} / {formatBytes(dl.total)}
                      {:else}
                        {formatBytes(dl.loaded)}…
                      {/if}
                    </span>
                    <button type="button" class="btn small" onclick={() => cancelDownload(a.relative_path)}>Cancel</button>
                  {:else}
                    <button type="button" class="btn small" onclick={() => void download(a)}><Icon name="download" size={12} /> Download</button>
                  {/if}
                </div>
                {#if showProv && chain}
                  <CiArtifactProvenanceCard {chain} />
                {/if}
              </li>
            {/each}
          </ul>
        {/if}
      </div>
    {:else if extra}
      {#if extra.lazy.component}
        <extra.lazy.component {controller} {job} number={d.number} {onpick} {deploysEnded} />
      {:else}
        <div class="part-error"><LoadState variant="compact" what={extra.label} loading={!extra.lazy.error} error={extra.lazy.error ?? ''} onretry={extra.lazy.retry} empty /></div>
      {/if}
    {:else}
      <div class="scroll" use:keepScroll={'changes'} data-testid="jk-changes">
        {#if extrasError && d.extras_loaded === false}
          <div class="part-error">
            <LoadState variant="compact" what="the changes" error={extrasError} onretry={onretryextras} empty />
          </div>
        {:else if extrasLoading && d.extras_loaded === false}
          <div class="part-error">
            <LoadState variant="compact" what="the changes" loading empty rows={3} />
          </div>
        {:else if d.changes.length === 0}
          <p class="none">No changes since the previous build.</p>
        {:else}
          <ul class="list">
            {#each changes as group, i (i)}
              {@const first = group[0]}
              <li>
                <button type="button" class="btn link small mono sha" onclick={() => void copyWithToast(first.commit, 'commit SHA')} title="Copy commit SHA {first.commit}">{first.commit.slice(0, 8)}</button>
                <div class="change-body">
                  <span dir="auto">{first.message}</span>
                  <div class="meta">
                    {first.author}{first.repository_group ? ` · Repository ${first.repository_group}` : ''}
                    {#if group.length === 1 && first.checkout} · Checkout {first.checkout}{/if}
                  </div>
                  {#if group.length > 1}
                    <details>
                      <summary>{group.length} checkouts</summary>
                      {#each group as c, index (index)}
                        <div>Checkout {c.checkout ?? index + 1} · {c.author} · <bdi>{c.message}</bdi></div>
                      {/each}
                    </details>
                  {/if}
                </div>
              </li>
            {/each}
          </ul>
        {/if}
      </div>
    {/if}
  </div>
</div>

<style>
  .build {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
    min-width: 0;
  }
  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 10px;
    padding: 10px 16px 4px;
  }
  .diag {
    margin-inline-start: auto;
  }
  .answered {
    margin: 0;
    padding: 2px 16px 6px;
    list-style: none;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .answered li {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-wrap: wrap;
  }
  .answered strong {
    color: var(--text);
    font-weight: 500;
  }
  .num {
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  .version {
    padding: 1px 6px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .meta {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .notice,
  .none,
  .sum {
    margin: 0;
    padding: 8px 16px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .graph-toggle {
    align-self: stretch;
    justify-content: flex-start;
    min-inline-size: 0;
    min-block-size: 40px;
    margin-inline: 8px;
    text-align: start;
  }
  .change-body {
    display: grid;
    min-inline-size: 0;
    overflow-wrap: anywhere;
    gap: 2px;
  }
  .change-body summary { cursor: pointer; color: var(--accent-text); }
  .graph-toggle .grow, .stage-source, .fail-name { overflow-wrap: anywhere; white-space: normal; }
  .stage-source { block-size: auto; min-block-size: 32px; text-align: start; }
  .fail pre { overflow-wrap: anywhere; }
  .part-error {
    padding: 4px 16px;
  }
  .tabs-row {
    padding-inline: 16px;
    border-bottom: 1px solid var(--separator);
  }
  .panel {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
  }
  .scroll {
    flex: 1;
    min-height: 0;
    overflow: auto;
  }
  .fail {
    padding: 6px 16px;
    border-bottom: 1px solid var(--separator);
  }
  .fail-name {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--danger);
    font-size: var(--fs-s);
  }
  pre {
    margin: 4px 0 0;
    white-space: pre-wrap;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .list {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .list li {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 16px;
    border-bottom: 1px solid var(--separator);
    font-size: var(--fs-s);
  }
  .list li.jk-art {
    display: block;
    padding: 0;
  }
  .jk-art-row {
    display: flex;
    align-items: center;
    gap: 8px;
    padding-block: 6px;
    padding-inline: 16px;
  }
  .grow {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .sha {
    color: var(--text-dim);
  }
  .more-row {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 16px;
  }
</style>
