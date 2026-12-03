<script lang="ts">
  // The build page (design §3): a header row (status, build, duration,
  // cause, branch / commit, parameters), the stage graph (parallel branches
  // stacked), then Log · Tests · Artefacts · Changes. A failed build opens
  // on its failing stage's log (the console picks the stage).
  import StatusBadge from '../../../lib/components/StatusBadge.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { authedBlobUrl } from '../../../lib/api/client';
  import { downloadBlobUrl } from '../../../lib/downloadBlob';
  import { copyWithToast } from '../../../lib/clipboard';
  import { now } from '../../../lib/stores/now.svelte';
  import { toastError } from '../../../lib/toastError';
  import { jenkinsApi } from '../../../lib/api/jenkins';
  import type { JenkinsBuildSummary, JenkinsBuildView, JenkinsStage } from '../../../lib/api/types';
  import StageGraph from './StageGraph.svelte';
  import BuildLog from './BuildLog.svelte';
  import { buildStatus, durationText } from './jenkinsModel';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import type { JenkinsBuildTab } from './jenkinsViewState';

  interface Props {
    controller: string;
    job: string;
    builds: JenkinsBuildSummary[];
    view: JenkinsBuildView;
    /** The stage whose log is shown; null = the whole log. */
    stage: JenkinsStage | null;
    onstage: (s: JenkinsStage | null) => void;
    onpick: (number: number) => void;
    refresh: number;
    /** The build's page in Jenkins. */
    buildUrl: string;
    /** Controlled build detail tab (persisted across module switches by JenkinsConsole). */
    tab?: JenkinsBuildTab;
    ontab?: (t: JenkinsBuildTab) => void;
    /** "Diagnose with an agent" (a failed or unstable build). */
    ondiagnose?: () => void;
  }
  let { controller, job, builds, view, stage, onstage, onpick, refresh, buildUrl, tab: controlledTab, ontab, ondiagnose }: Props = $props();

  type Tab = JenkinsBuildTab;
  let localTab = $state<Tab>('log');
  const tab = $derived<Tab>(controlledTab ?? localTab);
  function setTab(next: Tab): void {
    localTab = next;
    ontab?.(next);
  }
  const d = $derived(view.detail);
  const st = $derived(buildStatus(d));
  const elapsed = $derived(d.building ? Math.max(0, now() - d.timestamp) : d.duration_ms);
  const tests = $derived(view.tests);
  const tabs = $derived([
    { id: 'log' as const, label: 'Log' },
    { id: 'tests' as const, label: 'Tests', count: tests ? (tests.failed ? `${tests.failed} failed` : tests.passed) : undefined },
    { id: 'artefacts' as const, label: 'Artefacts', count: d.artifacts.length || undefined },
    { id: 'changes' as const, label: 'Changes', count: d.changes.length || undefined },
  ]);
  const graphView = $derived(view.stages.source === 'graph_view');
  /** "OS=linux › Build": the selected stage and its parent (a matrix cell's
   *  stages share names); the whole path is the button's title. */
  const stagePath = $derived.by(() => {
    const path = (list: JenkinsStage[], id: string): string[] | null => {
      for (const s of list) {
        if (s.id === id) return [s.name];
        const sub = path(s.children, id);
        if (sub) return [s.name, ...sub];
      }
      return null;
    };
    return stage ? (path(view.stages.stages, stage.id) ?? [stage.name]).join(' › ') : '';
  });
  const stageShort = $derived(stagePath.split(' › ').slice(-2).join(' › '));
  const shownParams = $derived(d.parameters.map((p) => `${p.name}=${p.secret ? '••• (set)' : String(p.value ?? '')}`));

  function pickStage(s: JenkinsStage): void {
    setTab('log');
    onstage(s);
  }

  /** The build switcher: the header's menu button, not a native select (redesign.md "HeaderChrome"). */
  function pickBuild(e: MouseEvent): void {
    const list = builds.some((b) => b.number === d.number) ? builds : [d, ...builds];
    const items = list.map((b) => ({ label: `#${b.number} · ${buildStatus(b).label}`, checked: b.number === d.number, action: () => (b.number !== d.number ? onpick(b.number) : undefined) }));
    ctxMenu.show(e, items, { filter: list.length > 8, filterPlaceholder: 'Find a build' });
  }

  async function download(a: { file_name: string; relative_path: string }): Promise<void> {
    try {
      downloadBlobUrl(await authedBlobUrl(jenkinsApi.artifactPath(controller, job, d.number, a.relative_path)), a.file_name);
    } catch (e) {
      toastError(`Couldn’t download ${a.file_name}`, e);
    }
  }
</script>

<div class="build" data-testid="jk-build" data-number={d.number} data-result={st.key}>
  <div class="head">
    <StatusBadge status={st} testid="jk-build-status" />
    <button type="button" class="btn small ghost num" aria-haspopup="menu" aria-label="Build #{d.number}: pick another build" title="Pick a build" onclick={pickBuild} data-testid="jk-build-pick">#{d.number}<Icon name="chevronDown" size={12} /></button>
    <span class="meta" title="Duration">{durationText(elapsed)}{d.building && d.estimated_duration_ms > 0 ? ` of about ${durationText(d.estimated_duration_ms)}` : ''}</span>
    {#if d.causes.length}<span class="meta">{d.causes.join(' · ')}</span>{/if}
    {#if d.branch || d.revision}
      <span class="meta mono" title={d.revision}>
        <Icon name="branch" size={12} /> {(d.branch ?? '').replace(/^refs\/remotes\/origin\//, '')}{d.revision ? ` @ ${d.revision.slice(0, 8)}` : ''}
        {#if d.revision}
          <button type="button" class="icon-btn" onclick={() => void copyWithToast(d.revision!, 'commit SHA')} aria-label="Copy commit SHA" title="Copy commit SHA {d.revision}"><Icon name="copy" size={12} /></button>
        {/if}
      </span>
    {/if}
    {#each shownParams as p, i (i)}<Badge variant="outline" label={p} title={p} />{/each}
    {#if ondiagnose && !d.building && (d.result === 'FAILURE' || d.result === 'UNSTABLE')}
      <button type="button" class="btn small diag" onclick={ondiagnose} data-testid="jk-diagnose-btn"><Icon name="assistant" size={12} />Diagnose with an agent…</button>
    {/if}
  </div>

  {#if view.stages_error}
    <div class="part-error" data-testid="jk-stages-error">
      <LoadState variant="compact" what="the stages" error={view.stages_error} empty />
    </div>
  {:else if view.stages.source === 'none'}
    <p class="notice">This controller has neither Pipeline Graph View nor Stage View, so Otto shows the console only.</p>
  {:else if view.stages.stages.length > 0}
    <!-- A stage's own log is Graph View's: with Stage View only the boxes are not buttons. -->
    <StageGraph stages={view.stages.stages} selected={stage?.id ?? null} onselect={graphView ? pickStage : undefined} />
  {/if}

  <div class="tabs-row">
    <Tabs label="Build details" {tabs} value={tab} onchange={setTab} idBase="jk-build" />
  </div>

  <div class="panel" role="tabpanel" id="jk-build-panel-{tab}" aria-labelledby="jk-build-tab-{tab}">
    {#if tab === 'log'}
      {#if graphView}
        <div class="log-bar">
          <div class="segmented" role="group" aria-label="Log">
            <button type="button" class:active={!stage} aria-pressed={!stage} onclick={() => onstage(null)} data-testid="jk-log-whole">Whole log</button>
            <button
              type="button"
              class:active={!!stage}
              aria-pressed={!!stage}
              title={stage ? stagePath : 'Pick a stage in the graph'}
              onclick={() => { const first = view.stages.stages[0]; if (first) onstage(first); }}
              data-testid="jk-log-stage"
              class="stage-btn"
            >{stage ? `This stage: ${stageShort}` : 'This stage'}</button>
          </div>
        </div>
      {:else if view.stages.source === 'stage_view'}
        <p class="notice" data-testid="jk-log-whole-only">The whole log: a stage’s own log needs the Pipeline Graph View plugin on this controller.</p>
      {/if}
      {#key `${controller}|${job}|${d.number}`}
        <BuildLog {controller} {job} number={d.number} {stage} {refresh} consoleUrl="{buildUrl}console" />
      {/key}
    {:else if tab === 'tests'}
      <div class="scroll" data-testid="jk-tests">
        {#if view.tests_error}
          <div class="part-error" data-testid="jk-tests-error">
            <LoadState variant="compact" what="the test results" error={view.tests_error} empty />
          </div>
        {:else if !tests}
          <p class="none">This build recorded no test results.</p>
        {:else}
          <p class="sum">{tests.passed} passed · {tests.failed} failed · {tests.skipped} skipped</p>
          <!-- By index: the same case fails in several parallel or matrix branches. -->
          {#each tests.failures as f, i (i)}
            <div class="fail">
              <div class="fail-name"><Icon name="x" size={12} /> <span class="mono">{f.class_name}.{f.name}</span></div>
              {#if f.error}<pre class="mono">{f.error}</pre>{/if}
            </div>
          {/each}
        {/if}
      </div>
    {:else if tab === 'artefacts'}
      <div class="scroll" data-testid="jk-artefacts">
        {#if d.artifacts.length === 0}
          <p class="none">This build archived no artefacts.</p>
        {:else}
          <ul class="list">
            {#each d.artifacts as a (a.relative_path)}
              <li>
                <Icon name="file" size={14} />
                <span class="mono grow">{a.relative_path}</span>
                <button type="button" class="btn small" onclick={() => void download(a)}><Icon name="download" size={12} /> Download</button>
              </li>
            {/each}
          </ul>
        {/if}
      </div>
    {:else}
      <div class="scroll" data-testid="jk-changes">
        {#if d.changes.length === 0}
          <p class="none">No changes since the previous build.</p>
        {:else}
          <ul class="list">
            <!-- By index: a build that checks the same repository out twice lists a commit twice. -->
            {#each d.changes as c, i (i)}
              <li><button type="button" class="btn link small mono sha" onclick={() => void copyWithToast(c.commit, 'commit SHA')} title="Copy commit SHA {c.commit}">{c.commit.slice(0, 8)}</button><span class="grow" dir="auto">{c.message}</span><span class="meta">{c.author}</span></li>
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
  .num {
    font-weight: 600;
    font-variant-numeric: tabular-nums;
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
  .log-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 16px;
  }
  .log-bar .segmented {
    min-width: 0;
    max-width: 100%;
  }
  .log-bar .segmented button {
    white-space: nowrap;
  }
  .stage-btn {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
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
  .grow {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .sha {
    color: var(--text-dim);
  }
</style>
