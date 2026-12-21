<script module lang="ts">
  import type { GhaPin, GhaRunPage as GhaRunList, GhaRunView, GhaStatusResp } from '../../../lib/api/types';
  import type { WorkflowsState } from './ghaModel';
  import { safeJsonParse } from '../../../lib/safeJson';
  // Page memory per connection (DESIGN §11 "Return to the CI page"): the
  // pane's data, the open workflow's runs and the last run read, so a return
  // paints at once and refreshes after.
  interface Mem {
    status?: GhaStatusResp;
    pins?: GhaPin[];
    pinWrite?: Promise<void>;
    workflows: Map<string, WorkflowsState>;
    wfRev?: Map<string, number>;
    runs?: { wf: string; page: GhaRunList };
    view?: { key: string; view: GhaRunView };
  }
  const memory = new Map<string, Mem>();
  function memFor(id: string): Mem {
    let m = memory.get(id);
    if (!m) memory.set(id, (m = { workflows: new Map() }));
    return m;
  }
</script>

<script lang="ts">
  // The CI/CD page's GitHub Actions provider console (../providers.ts; the
  // page shell CiPage owns which connection is selected and its switcher):
  // the pane (GhaPane — Waiting for approval, Pinned, Recent, All) and the run
  // page (GhaRunPage). The header's one primary follows the run: Review
  // approval… while a deployment waits, else Run workflow…; the rest in ⋯.
  // Reads repeat only while the page is visible: the pane every 15 s, an
  // in-progress run every 5 s (both ETag-revalidated by the daemon, so an
  // unchanged answer costs no rate limit); a finished run is not polled.
  // Kept state per connection and window (ghaViewState.ts). Nothing starts
  // on its own: every action is the person's, confirmed first.
  import { untrack, type Snippet } from 'svelte';
  import PageHeader from '../../../lib/components/PageHeader.svelte';
  import PageBody from '../../../lib/components/PageBody.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import ListDetail from '../../../lib/components/side/ListDetail.svelte';
  import type { MenuItem } from '../../../lib/contextmenu.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { taskTargets } from '../../../lib/taskTargets.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { copyWithToast } from '../../../lib/clipboard';
  import { openExternal } from '../../../lib/external';
  import { toastError } from '../../../lib/toastError';
  import { pollWhileVisible, type Poller } from '../../../lib/poll';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { ghaApi } from '../../../lib/api/gha';
  import type { GhaActionResult, GhaConnection } from '../../../lib/api/types';
  import { ghaStatus, isLive, landing, landingJob, paneRows, runUrl, wfKey, type PaneRow } from './ghaModel';
  import { runCancel, runRerun, runScopedJobRerun } from './ghaActions';
  import type { RunRerunAdvisory } from '../ciAnalysisModel';
  import { getGhaViewState, NO_HISTORY_FILTER, selectGha, setGhaViewState, type GhaHistoryFilter, type GhaSel, type GhaTab, type GhaViewState } from './ghaViewState';
  import GhaPane from './GhaPane.svelte';
  import GhaRunPage from './GhaRunPage.svelte';

  const Dispatch = lazyComponent(() => import('./GhaDispatchModal.svelte'));
  const Review = lazyComponent(() => import('./GhaReviewDialog.svelte'));
  const Diagnose = lazyComponent(() => import('./GhaDiagnoseAside.svelte'));

  interface Props {
    connections: GhaConnection[];
    selected: string;
    onselect: (id: string) => void;
    onmanage: () => void;
    onedit?: () => void;
    switcher?: Snippet;
    connectionNotice?: Snippet;
    /** Every CI connection to switch to (CiPage): the phone's ⋯ "Connection" submenu. */
    phoneItems?: () => MenuItem[];
  }
  let { connections, selected, onmanage, onedit, switcher, phoneItems, connectionNotice }: Props = $props();

  const conn = $derived(connections.find((c) => c.id === selected) ?? connections[0]);
  const connId = $derived(conn.id);
  const canEdit = $derived(auth.can('ci', 'edit'));

  let status = $state.raw<GhaStatusResp | null>(null);
  let statusError = $state('');
  let pins = $state.raw<GhaPin[] | null>(null);
  let workflows = $state.raw<Map<string, WorkflowsState>>(new Map());
  // Kept view (ghaViewState), mirrored here for rendering.
  let sel = $state.raw<GhaSel | null>(null);
  let tab = $state<GhaTab>('log');
  let q = $state('');
  let folded = $state.raw<string[]>([]);
  let openRepos = $state.raw<string[]>([]);
  let openNodes = $state.raw<string[]>([]);
  let history = $state.raw<GhaHistoryFilter>({ ...NO_HISTORY_FILTER });
  let listScroll = $state(0);
  let tabScroll = $state.raw<GhaViewState['tabScroll']>({});
  let recent = $state.raw<GhaViewState['recent']>([]);
  let phoneRun = $state(false);

  let runs = $state.raw<GhaRunList | null>(null);
  let runsError = $state('');
  let view = $state.raw<GhaRunView | null>(null);
  let viewError = $state('');
  let dispatchFor = $state.raw<{ repo: string; workflow: number; ref?: string } | null>(null);
  let reviewOpen = $state(false);
  let reviewEnvId = $state<number | undefined>(undefined);
  function openReview(envId?: number): void {
    reviewEnvId = envId;
    reviewOpen = true;
  }
  let investigateFor = $state.raw<{
    repo: string;
    runId: number;
    runNumber: number;
    attempt: number;
    jobId: number;
    jobName: string;
  } | null>(null);
  let runAdvisory = $state.raw<RunRerunAdvisory | null>(null);
  /** Bumped after an action: the run is read again now (and followed while it runs). */
  let runNonce = $state(0);

  let statusPoller: Poller | null = null;
  let runPoller: Poller | null = null;

  // The newest run may be implicit in sel. Capture the concrete run and
  // attempt on screen, including a previously selected historical attempt.
  $effect(() => {
    const capture: NonNullable<typeof taskTargets.github> = () => {
      const run = view?.run;
      if (!isPageActive() || !run || !sel || run.id !== runId || run.repo !== sel.repo ||
        run.workflow_id !== sel.workflow || conn.account_missing || !conn.repos.includes(run.repo)) return null;
      const attempt = sel.attempt ?? view?.jobs[0]?.run_attempt ?? run.run_attempt;
      return { kind: 'ci', controller: connId, job: run.repo, number: run.id,
        github: { workflow: run.workflow_id, attempt },
        label: 'GitHub Actions · ' + run.repo + ' · ' + run.name + ' #' + run.run_number + ' · attempt ' + attempt };
    };
    taskTargets.github = capture;
    // Selecting an already mounted connection does not trigger the mount
    // effect below. Use the same path as a manual run selection.
    const onSelect = (event: Event) => {
      if ((event as CustomEvent<string>).detail !== connId || conn.account_missing) return;
      const next = getGhaViewState(connId).sel;
      if (next?.run && conn.repos.includes(next.repo)) pick(next);
    };
    window.addEventListener('otto:ci-select', onSelect);
    return () => {
      window.removeEventListener('otto:ci-select', onSelect);
      if (taskTargets.github === capture) delete taskTargets.github;
    };
  });

  // A connection switch (or the first mount) restores that connection's kept
  // view and paints from page memory, then reads the pane.
  $effect(() => {
    const id = connId;
    untrack(() => {
      const v = getGhaViewState(id);
      sel = v.sel;
      tab = v.tab;
      q = v.q;
      folded = v.folded;
      // A first visit opens the repositories when there are only a few.
      openRepos = v.at ? v.repos : conn.repos.length <= 3 ? [...conn.repos] : [];
      openNodes = v.open;
      history = v.history;
      listScroll = v.listScroll;
      tabScroll = v.tabScroll;
      recent = v.recent;
      phoneRun = v.phoneRun;
      const m = memFor(id);
      status = m.status ?? null;
      statusError = '';
      pins = m.pins ?? null;
      workflows = m.workflows;
      runs = m.runs && sel && m.runs.wf === wfKey(sel.repo, sel.workflow) ? m.runs.page : null;
      runsError = '';
      view = null;
      viewError = '';
      dispatchFor = null;
      reviewOpen = false;
      investigateFor = null;
      runAdvisory = null;
      if (!m.pins) void loadPins(id);
    });
    statusPoller = untrack(() => pollWhileVisible((signal) => loadStatus(id, signal), { ms: 15_000 }));
    return () => {
      statusPoller?.stop();
      statusPoller = null;
    };
  });

  async function loadStatus(id: string, signal?: AbortSignal): Promise<boolean> {
    try {
      const s = await ghaApi.status(id, signal);
      if (id !== connId || signal?.aborted) return true;
      status = s;
      statusError = '';
      memFor(id).status = s;
      land();
      return true;
    } catch (e) {
      if (id === connId && !signal?.aborted) statusError = loadErrorText(e);
      return false;
    }
  }

  const pinsRev = new Map<string, number>();
  async function loadPins(id: string): Promise<void> {
    const rev = (pinsRev.get(id) ?? 0) + 1;
    pinsRev.set(id, rev);
    try {
      const list = await ghaApi.pins(id);
      if (rev !== pinsRev.get(id)) return;
      memFor(id).pins = list;
      if (id !== connId) return;
      pins = list;
      land();
    } catch {
      // Transient read failure: keep any already-loaded pins; only unlock landing on cold start.
      if (id !== connId || rev !== pinsRev.get(id)) return;
      if (pins === null) {
        pins = [];
        land();
      }
    }
  }

  /** A cold start (nothing kept) opens the first run waiting for approval, else the first pin, else the newest run. */
  function land(): void {
    if (sel || !status || !pins) return;
    const s = landing(null, status, pins);
    if (s) pick(s, false);
  }

  // A repository's workflows are read when it is opened (all of them while the filter has text).
  const openRepoSet = $derived(new Set(openRepos));
  const wanted = $derived(q.trim() ? conn.repos : conn.repos.filter((r) => openRepoSet.has(r) || r === sel?.repo));
  $effect(() => {
    const id = connId;
    const list = wanted;
    untrack(() => {
      for (const r of list) if (!workflows.has(r)) void loadWorkflows(id, r);
    });
  });
  async function loadWorkflows(id: string, repo: string): Promise<void> {
    const m = memFor(id);
    const revs = (m.wfRev ??= new Map());
    const rev = (revs.get(repo) ?? 0) + 1;
    revs.set(repo, rev);
    const put = (st: WorkflowsState) => {
      if (revs.get(repo) !== rev) return;
      m.workflows = new Map(m.workflows).set(repo, st);
      if (id === connId) workflows = m.workflows;
    };
    put('loading');
    try {
      put(await ghaApi.workflows(id, repo));
    } catch (e) {
      put({ error: loadErrorText(e) });
    }
  }

  const rows = $derived(
    paneRows({ repos: conn.repos, status, workflows, pins: pins ?? [], recent, q, folded: new Set(folded), openRepos: new Set(q.trim() ? conn.repos : openRepos) }),
  );

  // The open workflow's newest runs (the run picker, and "its newest run"):
  // read when it opens and again when the pane's poll sees one of its runs change.
  const wf = $derived(sel ? wfKey(sel.repo, sel.workflow) : null);
  const seen = $derived.by(() => {
    if (!sel || !status) return '';
    const s = sel;
    const r = status.repos.find((x) => x.repo === s.repo);
    return (r ? [...r.waiting, ...r.running, ...r.recent] : []).filter((x) => x.workflow_id === s.workflow).map((x) => `${x.id}:${x.status}:${x.run_attempt}`).sort().join(',');
  });
  $effect(() => {
    const k = wf;
    void seen;
    if (!k) return;
    untrack(() => void loadRuns(connId, sel!));
  });
  let runsRev = 0;
  async function loadRuns(id: string, s: GhaSel): Promise<void> {
    const rev = ++runsRev;
    const k = wfKey(s.repo, s.workflow);
    try {
      const page = await ghaApi.runs(id, { repo: s.repo, workflow_id: s.workflow, per_page: 30 });
      if (rev !== runsRev || connId !== id || wf !== k) return;
      memFor(id).runs = { wf: k, page };
      if (sel?.run === null && view && view.run.id !== page.runs[0]?.id) {
        reviewOpen = false;
        view = null;
        viewError = '';
      }
      runs = page;
      runsError = '';
    } catch (e) {
      if (rev === runsRev && id === connId && wf === k) runsError = loadErrorText(e);
    }
  }

  // The run on screen: the one picked, else the workflow's newest.
  const runId = $derived(sel?.run ?? runs?.runs[0]?.id ?? null);
  // What the pane's poll knows of it: a re-run of a finished run starts following it again.
  const runSig = $derived.by(() => {
    const r = status?.repos.flatMap((x) => [...x.waiting, ...x.running, ...x.recent]).find((x) => x.id === runId);
    return r ? `${r.status}:${r.run_attempt}` : '';
  });
  const runKey = $derived(sel && runId ? JSON.stringify([connId, sel.repo, runId, sel.attempt]) : null);
  $effect(() => {
    const k = runKey;
    void runSig;
    void runNonce;
    if (!k) return;
    const parsed = safeJsonParse<[string, string, number, number | null] | null>(k, null);
    if (!Array.isArray(parsed) || parsed.length < 4) return;
    const [id, repo, rid, attempt] = parsed;
    untrack(() => {
      const m = memFor(id).view;
      if (view?.run.id !== rid) view = m?.key === k ? m.view : null;
      viewError = '';
    });
    runPoller = untrack(() => pollWhileVisible((signal) => loadRun(id, repo, rid, attempt, k, signal), { ms: 5000 }));
    runPoller.setPaused?.(!untrack(isPageActive));
    return () => {
      runPoller?.stop();
      runPoller = null;
    };
  });

  $effect(() => {
    const paused = !isPageActive();
    statusPoller?.setPaused?.(paused);
    runPoller?.setPaused?.(paused);
  });
  async function loadRun(id: string, repo: string, rid: number, attempt: number | null, k: string, signal: AbortSignal): Promise<boolean> {
    try {
      const v = await ghaApi.run(id, repo, rid, attempt ?? undefined, signal);
      if (k !== runKey || signal.aborted) return true;
      view = v;
      viewError = '';
      memFor(id).view = { key: k, view: v };
      // A finished run does not change: no more reads until an action or the pane says otherwise.
      if (!isLive(v.run)) {
        runPoller?.stop();
        runPoller = null;
      }
      return true;
    } catch (e) {
      if (k === runKey && !signal.aborted) viewError = loadErrorText(e);
      return false;
    }
  }

  const job = $derived(view ? (view.jobs.find((j) => j.id === sel?.job) ?? landingJob(view.jobs)) : undefined);
  const wfName = $derived(view?.run.name ?? runs?.runs[0]?.name ?? rows.find((r): r is Extract<PaneRow, { kind: 'wf' }> => r.kind === 'wf' && r.repo === sel?.repo && r.id === sel.workflow)?.name ?? '');

  function keepSel(s: GhaSel): void {
    sel = s;
    setGhaViewState(connId, { sel: s });
  }
  function pick(s: GhaSel, push = true): void {
    const same = sel?.repo === s.repo && sel.workflow === s.workflow;
    if (!same) {
      runs = null;
      runsError = '';
    }
    // Switching from newest to that exact run leaves the poll key
    // unchanged. Nothing will reload a view cleared on that transition.
    if (!same || runId !== (s.run ?? runs?.runs[0]?.id ?? null) || sel?.attempt !== s.attempt) {
      reviewOpen = false;
      investigateFor = null;
      runAdvisory = null;
      view = null;
      viewError = '';
    }
    const v = selectGha(connId, s);
    sel = s;
    recent = v.recent;
    tabScroll = v.tabScroll;
    openNodes = v.open;
    if (push) setPhone(true);
  }
  function setPhone(open: boolean): void {
    phoneRun = open;
    setGhaViewState(connId, { phoneRun: open });
  }
  function toggle(list: string[], x: string): string[] {
    return list.includes(x) ? list.filter((y) => y !== x) : [...list, x];
  }

  /** After an action: read the run and the pane again now. */
  let later: ReturnType<typeof setTimeout> | undefined;
  function acted(res: GhaActionResult | null): void {
    if (!res) return;
    runNonce++;
    statusPoller?.now();
    if (res.action === 'dispatch') {
      dispatchFor = null;
      if (res.run_id && res.workflow_id) pick({ repo: res.repo, workflow: res.workflow_id, run: res.run_id, attempt: null, job: null }, false);
      // GitHub lists a dispatched run a few seconds later.
      clearTimeout(later);
      later = setTimeout(() => {
        statusPoller?.now();
        if (sel) void loadRuns(connId, sel);
      }, 4000);
    }
    if (res.action === 'review') reviewOpen = false;
  }
  $effect(() => () => clearTimeout(later));

  async function togglePin(repo: string, id: number, on: boolean): Promise<void> {
    const owner = connId;
    // Each write returns the full pin list. Serialize per connection so
    // the last response represents all the writes that preceded it.
    const mem = memFor(owner);
    const prior = mem.pinWrite;
    const write = async () => {
      if (prior) await prior;
      const list = await ghaApi.setPin(owner, repo, id, on);
      pinsRev.set(owner, (pinsRev.get(owner) ?? 0) + 1);
      mem.pins = list;
      if (owner === connId) { pins = list; land(); }
    };
    const pending = mem.pinWrite = write().catch((e) => {
      toastError(on ? 'Couldn’t pin the workflow' : 'Couldn’t unpin the workflow', e);
    });
    await pending;
    if (mem.pinWrite === pending) delete mem.pinWrite;
  }
  const pinned = (repo: string, id: number) => !!pins?.some((p) => p.repo === repo && p.workflow_id === id);
  const wfUrl = (repo: string, id: number) => {
    const st = workflows.get(repo);
    return (Array.isArray(st) ? st.find((w) => w.id === id)?.html_url : undefined) ?? `https://github.com/${repo}/actions`;
  };

  function rowmenu(r: PaneRow): MenuItem[] {
    if (r.kind === 'run') return [{ label: 'Open in GitHub', icon: 'external', action: () => void openExternal(r.run.html_url) }];
    if (r.kind !== 'wf') return [];
    return [
      { label: r.pinned ? 'Unpin' : 'Pin', icon: 'pin', action: () => void togglePin(r.repo, r.id, !r.pinned) },
      ...(canEdit ? [{ label: 'Run workflow…', icon: 'play' as const, action: () => (dispatchFor = { repo: r.repo, workflow: r.id }) }] : []),
      { label: 'Open in GitHub', icon: 'external', action: () => void openExternal(wfUrl(r.repo, r.id)) },
    ];
  }

  const waiting = $derived(!!view?.pending.length);
  const startRun = () => sel && (dispatchFor = { repo: sel.repo, workflow: sel.workflow, ref: view?.run.head_branch });
  function openInvestigation(targetJob: { id: number; name: string; run_attempt: number }): void {
    const run = view?.run;
    if (!run) return;
    investigateFor = {
      repo: run.repo,
      runId: run.id,
      runNumber: run.run_number,
      attempt: targetJob.run_attempt || run.run_attempt,
      jobId: targetJob.id,
      jobName: targetJob.name,
    };
  }
  function more(): MenuItem[] {
    const out: MenuItem[] = [];
    const run = view?.run;
    const failedTarget = view
      ? (job && ghaStatus(job).key === 'failed'
          ? job
          : view.jobs.find((j) => ghaStatus(j).key === 'failed'))
      : undefined;
    if (failedTarget) {
      out.push({
        label: 'Investigate failure…',
        icon: 'assistant',
        action: () => openInvestigation(failedTarget),
      });
    }
    if (canEdit && sel && waiting) out.push({ label: 'Run workflow…', icon: 'play', action: startRun });
    if (canEdit && run) {
      const owner = conn, pickedJob = job;
      const failed = !!view?.jobs.some((j) => ghaStatus(j).key === 'failed');
      const current = () => conn.id === owner.id && conn.account_id === owner.account_id
        && view?.run.id === run.id && view.run.run_attempt === run.run_attempt && isLive(view.run) === isLive(run);
      if (isLive(run)) {
        out.push({ label: 'Cancel run…', icon: 'stop', danger: true, action: () => current() && void runCancel(owner, run, current).then(acted) });
      } else {
        const sameJob = () => current() && job?.id === pickedJob?.id;
        const advisory = typeof runAdvisory !== 'undefined' ? runAdvisory : null;
        out.push({ label: 'Re-run…', icon: 'refresh', action: () => sameJob() && void runRerun(owner, run, failed, pickedJob, sameJob, advisory).then(acted) });
      }
    }
    if (sel) {
      const s = sel;
      const on = pinned(s.repo, s.workflow);
      if (out.length) out.push({ separator: true });
      out.push({ label: on ? 'Unpin workflow' : 'Pin workflow', icon: 'pin', action: () => void togglePin(s.repo, s.workflow, !on) });
    }
    if (run) {
      const url = runUrl(run, sel?.attempt);
      out.push({ label: 'Open in GitHub', icon: 'external', action: () => void openExternal(url) });
      out.push({ label: 'Copy link', icon: 'link', action: () => void copyWithToast(url, 'Link') });
    }
    out.push({ label: 'Refresh', icon: 'refresh', action: refresh });
    out.push({ separator: true });
    // The phone has no header switcher: every CI connection is here.
    if (viewport.navDrawer && phoneItems) out.push(...phoneItems());
    out.push({ label: 'Connections…', icon: 'play', action: onmanage });
    return out;
  }
  function refresh(): void {
    statusPoller?.now();
    runNonce++;
    if (sel) void loadRuns(connId, sel);
    for (const repo of wanted) if (workflows.get(repo) !== 'loading') void loadWorkflows(connId, repo);
  }
  const paneMenu = (): MenuItem[] => [{ label: 'Refresh', icon: 'refresh', action: refresh }];
  const rate = $derived(view?.rate?.low ? view.rate : status?.rate);
</script>

{#snippet primaryAction()}
  {#if waiting}<button type="button" class="btn primary" onclick={() => openReview()} data-testid="gha-review-btn">Review approval…</button>
  {:else if canEdit && sel}<button type="button" class="btn primary" onclick={startRun} data-testid="gha-run-btn">Run workflow…</button>{/if}
{/snippet}

<div class="gha" data-testid="gha-console">
  <PageHeader title="CI/CD" icon="pipeline" {more}>
    {#snippet badge()}
      {#if !viewport.navDrawer}{@render switcher?.()}{/if}
    {/snippet}
    {#snippet actions()}{#if !viewport.navDrawer}{@render primaryAction()}{/if}{/snippet}
  </PageHeader>
  {@render connectionNotice?.()}
  <PageBody fill padded={false}>
    {#if conn.account_missing}
      <EmptyState variant="page" icon="play" title="This connection’s GitHub account was removed" body="Pick another of your GitHub accounts for it, or remove the connection." actionLabel={onedit ? 'Edit connection…' : 'Connections…'} onaction={onedit ?? onmanage} />
    {:else if !status && !pins?.length}
      <LoadState variant="page" empty what="the workflows of {conn.name}" loading={!statusError} error={statusError} onretry={() => statusPoller?.now()}>
        {#snippet errorActions()}{#if onedit}<button type="button" class="btn ci-edit" onclick={onedit}>Edit connection…</button>{/if}{/snippet}
      </LoadState>
    {:else}
      <ListDetail module="ci" pane="gha" name="Workflows" open={phoneRun} onback={() => setPhone(false)} title={wfName || undefined}>
        {#snippet list()}
          <GhaPane
            {rows}
            {q}
            selWf={wf}
            selRun={view?.run.id ?? null}
            scroll={listScroll}
            error={status ? statusError : ''}
            {rate}
            menu={paneMenu}
            {rowmenu}
            onq={(v) => {
              q = v;
              setGhaViewState(connId, { q: v });
            }}
            onfold={(g) => {
              folded = toggle(folded, g);
              setGhaViewState(connId, { folded });
            }}
            onrepo={(r) => {
              openRepos = toggle(openRepos, r);
              setGhaViewState(connId, { repos: openRepos });
            }}
            onworkflow={(repo, id) => (sel?.repo === repo && sel.workflow === id ? setPhone(true) : pick({ repo, workflow: id, run: null, attempt: null, job: null }))}
            onrun={(r) => pick({ repo: r.run.repo, workflow: r.run.workflow_id, run: r.run.id, attempt: null, job: null })}
            onscroll={(top) => setGhaViewState(connId, { listScroll: top })}
            onretry={() => statusPoller?.now()}
          />
        {/snippet}

        {#if !sel}
          <EmptyState variant="page" icon="play" title="No workflow runs yet" body="None of {conn.name}’s repositories has run a workflow lately. Pick a workflow in the list to run it." />
        {:else if view}
          <GhaRunPage
            {conn}
            {view}
            runs={runs?.runs ?? []}
            {job}
            open={new Set(openNodes)}
            {tab}
            {tabScroll}
            {history}
            error={viewError}
            phoneAction={viewport.navDrawer && !waiting ? primaryAction : undefined}
            onpickrun={(id) => pick({ ...sel!, run: id, attempt: null, job: null }, false)}
            onattempt={(n) => pick({ ...sel!, run: view!.run.id, attempt: n, job: null }, false)}
            onjob={(id) => keepSel({ ...sel!, job: id })}
            ontoggle={(k) => {
              openNodes = toggle(openNodes, k);
              setGhaViewState(connId, { open: openNodes });
            }}
            ontab={(t) => {
              tab = t;
              setGhaViewState(connId, { tab: t });
            }}
            onscroll={(t, top) => {
              tabScroll = { ...tabScroll, [t]: top };
              setGhaViewState(connId, { tabScroll });
            }}
            onhistory={(f) => {
              history = f;
              setGhaViewState(connId, { history: f });
            }}
            onreview={(envId) => openReview(envId)}
            onretry={() => (runPoller ? runPoller.now() : runNonce++)}
            oninvestigate={openInvestigation}
            onscopedrerun={canEdit && !isLive(view.run)
              ? (targetJob) => {
                  const owner = conn, run = view!.run;
                  const still = () => conn.id === owner.id && view?.run.id === run.id && !isLive(view.run);
                  void runScopedJobRerun(owner, run, targetJob, still).then(acted);
                }
              : undefined}
            onadvisory={(adv) => (runAdvisory = adv)}
          />
        {:else if viewError || (runsError && !runs)}
          <LoadState variant="page" empty what="the run" error={viewError || runsError} onretry={refresh} />
        {:else if runs && runs.runs.length === 0 && sel.run === null}
          <EmptyState
            variant="page"
            icon="play"
            title="No runs of {wfName || 'this workflow'} yet"
            body={canEdit ? 'Run it to see its jobs, graph and logs here.' : 'Nothing has run here yet.'}
            actionLabel={canEdit ? 'Run workflow…' : undefined}
            onaction={canEdit ? startRun : undefined}
          />
        {:else}
          <LoadState variant="page" empty what="the run" loading />
        {/if}
        {#snippet detail()}
          {#if investigateFor && Diagnose.component}
            {#key `${investigateFor.repo}#${investigateFor.runId}:${investigateFor.attempt}:${investigateFor.jobId}`}
              <Diagnose.component
                {conn}
                repo={investigateFor.repo}
                runId={investigateFor.runId}
                runNumber={investigateFor.runNumber}
                attempt={investigateFor.attempt}
                jobId={investigateFor.jobId}
                jobName={investigateFor.jobName}
                onclose={() => (investigateFor = null)}
              />
            {/key}
          {/if}
        {/snippet}
      </ListDetail>
    {/if}
  </PageBody>
</div>

{#if dispatchFor && Dispatch.component}
  <Dispatch.component {conn} repo={dispatchFor.repo} workflow={dispatchFor.workflow} initialRef={dispatchFor.ref} onclose={() => (dispatchFor = null)} ondone={acted} />
{/if}
{#if reviewOpen && view && Review.component}
  <Review.component {conn} run={view.run} jobs={view.jobs} pending={view.pending} canAnswer={canEdit} initialEnvironmentId={reviewEnvId} onclose={() => { reviewOpen = false; reviewEnvId = undefined; }} ondone={acted} />
{/if}

<style>
  .gha {
    display: flex;
    flex-direction: column;
    block-size: 100%;
    min-block-size: 0;
  }
  .gha :global(.bottom .action .btn) {
    min-block-size: 44px;
  }
</style>
