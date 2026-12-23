<script lang="ts">
  // Jenkins console. CiPage owns selection and recovery across providers.
  import { untrack, type Snippet } from 'svelte';
  import { on } from 'svelte/events';
  import { registry } from '../../../lib/commands.svelte';
  import PageHeader from '../../../lib/components/PageHeader.svelte';
  import PageBody from '../../../lib/components/PageBody.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import EnvBadge from '../../../lib/components/EnvBadge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import ListDetail from '../../../lib/components/side/ListDetail.svelte';
  import type { MenuItem } from '../../../lib/contextmenu.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { reportAction } from '../../../lib/receipts/send';
  import { loadErrorText } from '../../../lib/loadError';
  import { recallSelection, rememberSelection } from '../../../lib/lastSelection';
  import { isProdEnv } from '../../../lib/confirmProd';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import { copyWithToast } from '../../../lib/clipboard';
  import { openExternal } from '../../../lib/external';
  import { announce, announceShown } from '../../../lib/announce.svelte';
  import type { Poller } from '../../../lib/poll';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { jenkinsApi } from '../../../lib/api/jenkins';
  import type { JenkinsController, JenkinsJobViewExt } from '../../../lib/api/types';
  import { jenkinsExtApi } from './jenkinsExtApi';
  import { JenkinsStatusStore } from './jenkinsStatusStore.svelte';
  import { FRESH_MS, keepBuild, keepJob, pageMemory, warmFor } from './jenkinsPageMemory';
  import { primeJenkinsLog } from './log/logModel.svelte';
  import { JenkinsPane } from './jenkinsPane.svelte';
  import { runAbort, runRebuild, runRepoScan, runStartBuild, whereText } from './jenkinsActions';
  import { startBuildCorrelate, startConsoleLive, startQueueFollow, TimerBag, type ScopedQueue } from './jenkinsFollowers';
  import BuildPage from './BuildPage.svelte';
  import { hasEnvironments, loadLinkEditor, reloadEnvConfig } from './env';
  import JobsPane from './JobsPane.svelte';
  import ParamsModal from './ParamsModal.svelte';
  import QueuePopover from './QueuePopover.svelte';
  import { BuildInputs } from './input/buildInputs.svelte';
  import { findJob, isContainer, jobLabel, landingJob, parentOf } from './jenkinsModel';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { jenkinsOpen, type JenkinsOpenRequest } from '../../../lib/jenkins/jenkinsOpen.svelte';
  import { getJenkinsViewState, setJenkinsViewState, type JenkinsBuildTab } from './jenkinsViewState';
  const ReportLink = lazyComponent(() => import('../../../lib/components/ReportBacklink.svelte'));
  const Replay = lazyComponent(() => import('../../../lib/jenkins/ReplayModal.svelte'));
  const Diagnose = lazyComponent(() => import('./JenkinsDiagnoseAside.svelte'));
  const FindBuilds = lazyComponent(() => import('./FindBuilds.svelte'));
  const LinkEditor = lazyComponent(loadLinkEditor);

  interface Props {
    connections: JenkinsController[];
    selected: string;
    onselect: (id: string) => void;
    onmanage: () => void;
    onedit?: () => void;
    switcher?: Snippet; connectionNotice?: Snippet;
    phoneItems?: () => MenuItem[];
  }
  let { connections: controllers, selected: ctrlId, onselect, onmanage, onedit, switcher, phoneItems, connectionNotice }: Props = $props();

  const hidden = () => document.visibilityState === 'hidden';
  const ctrl = $derived(controllers.find((c) => c.id === ctrlId) ?? controllers[0]);
  const ctrlKey = $derived(ctrl.id);
  const prod = $derived(isProdEnv(ctrl.environment));
  const canEdit = $derived(auth.can('ci', 'edit'));

  let mounted = true;
  const mem = $derived(pageMemory(ctrlKey));
  const treeStore = $derived(mem.tree);
  const buildStore = $derived(mem.build);
  const historyStore = $derived(mem.history);
  const statusStore = new JenkinsStatusStore();
  const timers = new TimerBag();
  /** Work that must not hold up the first paint of a return: after the frame. */
  const afterPaint = (fn: () => void) => requestAnimationFrame(() => timers.schedule(fn, 0));

  const pane = new JenkinsPane(() => ctrl, () => statusStore.status);
  const inputs = new BuildInputs(() => ({ ctrl, job: selected, view: buildStore.view, waiting: pane.waiting }), () => void statusStore.load(ctrl.id, !!popAnchor, isCtrl(ctrl.id)));
  /** One line above the build: the saved build is gone, the newest is shown. */
  let note = $state('');
  let findQuery = $state<string | null>(null); // initial query when Find builds is open
  let selected = $state<string | null>(null);
  let jobView = $state.raw<JenkinsJobViewExt | null>(null);
  let jobError = $state('');
  const freshJob = (id: string, full: string) => (p: Promise<JenkinsJobViewExt>) => treeStore.follow(p, (v) => { if (mounted && ctrl.id === id && selected === full) { jobView = v; keepJob(mem, full, v); } }); // a saved copy's Jenkins answer, in place
  let canBuildRetrying = $state(false);
  let buildTab = $state<JenkinsBuildTab>('log');
  let queued = $state.raw<ScopedQueue | null>(null);
  let queuePoller: Poller | null = null;
  let correlatePoller: Poller | null = null;

  let phoneOpen = $state(false);
  let paramsOpen = $state(false);
  let paramsBusy = $state<symbol | null>(null);
  let paramsError = $state.raw<unknown>('');
  let popAnchor = $state<HTMLElement | null>(null);
  let replayOpen = $state(false);
  let linkOpen = $state(false);
  let diagnoseFor = $state.raw<{ job: string; number: number } | null>(null);
  let handedOff = false, requestSeq = 0;

  $effect(() => jenkinsOpen.registerBuild(() => ({ ctrl, job: selected, number: jobView && buildStore.view?.detail.number })));
  const job = $derived(selected ? findJob(treeStore.tree, selected) : null);
  const mayBuild = $derived(canEdit && !!jobView?.can_build);
  const visibleQueued = $derived(queued && queued.controllerId === ctrl.id && queued.job === selected ? queued : null);

  const isCtrl = (id: string) => () => mounted && ctrl.id === id;
  const isBuild = (id: string, full: string, n: number) => () =>
    mounted && ctrl.id === id && selected === full && buildStore.number === n;
  /** `fn` on the open build, if any (the build page's retries and tab reads). */
  const onOpen = (fn: (full: string, n: number, isCurrent: () => boolean) => void) => () => {
    if (selected && buildStore.number !== null) fn(selected, buildStore.number, isBuild(ctrl.id, selected, buildStore.number));
  };

  function stopQueueFollow(clearState = true): void {
    queuePoller?.stop();
    queuePoller = null;
    if (clearState) queued = null;
  }

  function stopCorrelate(): void {
    correlatePoller?.stop();
    correlatePoller = null;
  }

  $effect(() => () => {
    mounted = false;
    stopQueueFollow(false);
    stopCorrelate();
    timers.clear();
  });

  const jobUrl = (full: string, baseUrl = ctrl.url): string => baseUrl + full.split('/').map((s) => `job/${encodeURIComponent(s)}/`).join('');

  function onBuildFinished(): void {
    void loadJobBuilds();
    // The root read stops two levels down: a deeper job's folder is read again, so its row leaves "Running".
    const up = (selected ?? '').split('/').length > 2 ? parentOf(selected!) : '';
    void loadTree().then(() => { const p = up ? findJob(treeStore.tree, up) : null; if (p?.children) void treeStore.loadFolder(ctrl.id, p, isCtrl(ctrl.id)); });
  }

  // ⌘K: Find builds while the page is open.
  $effect(() =>
    registry.register('ci-console', [
      { id: 'ci.find-builds', title: 'Find builds…', group: 'CI/CD', keywords: 'jenkins search build version branch commit parameter person', run: () => (findQuery = pane.filter.trim()) },
    ]),
  );

  // Mount or a controller switch restores its kept view: from page memory (painted at once, refreshed after the frame), else the saved place, else landing.
  $effect(() => {
    const id = ctrlKey;
    untrack(() => {
      stopQueueFollow(true);
      stopCorrelate();
      timers.clear();
      statusStore.reset();
      const saved = getJenkinsViewState(id);
      pane.restore(saved);
      buildTab = saved?.tab ?? 'log';
      note = '';
      paramsOpen = false;
      paramsBusy = null;
      paramsError = '';
      diagnoseFor = null;
      replayOpen = false;
      linkOpen = false;
      inputs.open = null;
      handedOff = jenkinsOpen.pending?.controller === id;
      jobError = '';
      canBuildRetrying = false;
      if (!handedOff && saved?.job && warmFor(mem, saved)) {
        selected = saved.job;
        jobView = mem.jobView!.view;
        phoneOpen = saved.phoneBuild;
        afterPaint(() => {
          if (!isCtrl(id)()) return;
          void statusStore.load(id, false, isCtrl(id));
          if (Date.now() - mem.readAt < FRESH_MS) return;
          mem.readAt = Date.now();
          void loadTree(false);
          void loadJobBuilds();
          void pane.loadPins();
        });
        return;
      }
      for (const f of saved?.open ?? []) treeStore.open.add(f);
      buildStore.resetAll(saved?.stageId);
      selected = null;
      jobView = null;
      phoneOpen = !!saved?.job && !!saved.phoneBuild;
      void pane.loadPins();
      if (!handedOff && saved?.job) {
        void selectJob(saved.job, saved.number ?? undefined, { restoring: true, restoreStageId: saved.stageId });
      }
      void statusStore.load(id, false, isCtrl(id));
      void loadTree(true);
    });
  });

  // Phone: the level shown is kept (both stay mounted). After the restore above: its first run saves the restored level.
  $effect(() => {
    const open = phoneOpen;
    untrack(() => setJenkinsViewState(ctrl.id, { phoneBuild: open }));
  });

  async function loadTree(land = false): Promise<void> {
    const id = ctrl.id;
    const loaded = await treeStore.load(id, isCtrl(id));
    if (!loaded || !land || handedOff || !mounted || ctrl.id !== id) return;
    if (selected) {
      void treeStore.loadAncestors(id, selected, isCtrl(id));
      return;
    }
    void treeStore.reopen(id, isCtrl(id));
    const saved = getJenkinsViewState(id);
    if (saved?.job) {
      void selectJob(saved.job, saved.number ?? findJob(loaded, saved.job)?.last_build?.number, {
        restoring: true,
        restoreStageId: saved.stageId,
      });
      return;
    }
    await Promise.all([pane.pinsReady, statusStore.firstRead]); // Waiting wins a cold landing
    if (!mounted || ctrl.id !== id || selected || handedOff) return;
    const full = landingJob(loaded, pane.waiting.map((e) => e.job), [...pane.pinnedHere], recallSelection(`jenkins.job.${id}`), pane.landing);
    if (full) void selectJob(full, pane.waiting.find((e) => e.job === full)?.number ?? findJob(loaded, full)?.last_build?.number);
  }

  async function selectJob(
    full: string,
    pick?: number,
    opts?: { restoring?: boolean; restoreStageId?: string | null | undefined },
  ): Promise<void> {
    const id = ctrl.id;
    if (queued && (queued.controllerId !== id || queued.job !== full)) stopQueueFollow(true);
    stopCorrelate();
    if (selected !== full) { paramsOpen = false; paramsBusy = null; paramsError = ''; }
    selected = full;
    rememberSelection(`jenkins.job.${id}`, full);
    if (opts?.restoring) {
      buildStore.pendingStageId = opts.restoreStageId;
    } else {
      buildStore.pendingStageId = undefined;
      setJenkinsViewState(id, { job: full, number: pick ?? null, stageId: undefined });
    }
    for (let p = parentOf(full); p; p = parentOf(p)) treeStore.open.add(p);
    void treeStore.loadAncestors(id, full, isCtrl(id));
    jobView = mem.jobs.get(full)?.view ?? null;
    jobError = '';
    note = '';
    canBuildRetrying = false;
    buildStore.resetAll(buildStore.pendingStageId);
    void historyStore.open(id, full, () => isCtrl(id)() && selected === full);
    pick ??= findJob(treeStore.tree, full)?.last_build?.number;
    if (pick !== undefined) {
      await Promise.all([loadJob(pick, opts?.restoring, true), openBuild(pick, true, opts?.restoring)]);
      // A kept build Jenkins no longer has: the job's newest, with a note.
      const newest = mem.jobView?.job === full ? mem.jobView.view.builds[0]?.number : undefined;
      if (opts?.restoring && buildStore.missing && newest !== undefined && newest !== pick && isCtrl(id)() && selected === full) {
        note = `Build #${pick} is no longer on Jenkins — showing #${newest}, the newest.`;
        await openBuild(newest);
      }
      return;
    }
    await loadJob(undefined, opts?.restoring, false);
  }

  let jobSeq = 0; async function loadJob(pick?: number, restoring = false, buildPrestarted = false): Promise<void> {
    const id = ctrl.id, full = selected, seq = ++jobSeq;
    if (!full || (buildPrestarted && Date.now() - (mem.jobs.get(full)?.at ?? 0) < FRESH_MS)) return; // seen moments ago
    try {
      const v = await jenkinsExtApi.job(id, full, freshJob(id, full));
      if (!mounted || seq !== jobSeq || ctrl.id !== id || selected !== full) return;
      jobView = v;
      keepJob(mem, full, v);
      mem.readAt = Date.now();
      jobError = '';
      // Preserve an explicitly requested historical build instead of replacing it with the newest.
      const n = pick ?? buildStore.number ?? v.builds[0]?.number ?? null;
      if (!buildPrestarted && (n !== buildStore.number || (!buildStore.view && !buildStore.viewError))) {
        void openBuild(n, true, restoring);
      }
    } catch (e) {
      if (mounted && ctrl.id === id && selected === full) jobError = loadErrorText(e);
    }
  }

  async function retryCanBuild(): Promise<void> {
    const id = ctrl.id;
    const full = selected;
    if (!full || !jobView || canBuildRetrying) return;
    canBuildRetrying = true;
    try {
      const v = await jenkinsExtApi.jobCanBuildProbe(id, full);
      if (!mounted || ctrl.id !== id || selected !== full || !jobView) return;
      jobView = { ...jobView, can_build: v.can_build, can_build_error: v.can_build_error };
    } catch (e) {
      if (mounted && ctrl.id === id && selected === full && jobView) {
        jobView = { ...jobView, can_build_error: loadErrorText(e) };
      }
    } finally {
      if (mounted && ctrl.id === id && selected === full) canBuildRetrying = false;
    }
  }

  async function openBuild(n: number | null, land = true, restoring = false): Promise<void> {
    const kept = n !== null && selected ? mem.builds.get(`${selected}#${n}`)?.view : undefined;
    if (kept) buildStore.show(ctrl.id, selected!, kept, restoring);
    else buildStore.prepareOpen(ctrl.id, selected, n, restoring);
    if (n === null || !selected) return;
    const id = ctrl.id;
    const full = selected;
    if (buildTab === 'log') primeJenkinsLog(id, full, n);
    if (!kept || kept.detail.building) await buildStore.loadBuild(id, full, n, buildTab, land && !kept, isBuild(id, full, n), onBuildFinished);
    else buildStore.ensureTabData(buildTab, id, full, isBuild(id, full, n));
    const d = buildStore.view?.detail;
    if (d && isBuild(id, full, n)()) pane.touch({ job: full, number: d.number, result: d.result ?? null, building: d.building });
  }

  /** False when the read failed (the last good list stays). `quiet` asks Jenkins itself, not the saved copy, and retries a build that did not open. */
  async function loadJobBuilds(quiet = false): Promise<boolean> {
    if (quiet && !jobView && jobError) { await loadJob(); if (jobError) return false; } // the first read failed
    // In the background: never over a job still opening or a parameters form.
    if (quiet && (!jobView || paramsOpen || (buildStore.number === null && jobView.builds.length))) return true;
    const id = ctrl.id, full = selected, seq = ++jobSeq;
    if (!full) return true;
    try {
      const v = await jenkinsExtApi.job(id, full, quiet ? undefined : freshJob(id, full));
      if (mounted && seq === jobSeq && ctrl.id === id && selected === full && !(quiet && paramsOpen)) {
        jobView = v;
        jobError = '';
        if (quiet && buildStore.number === null && v.builds[0]) void openBuild(v.builds[0].number, false); // the job's first build
        keepJob(mem, full, v);
        void historyStore.open(id, full, () => isCtrl(id)() && selected === full, false);
      }
    } catch { return false; }
    return !quiet || buildStore.number === null || buildStore.retryFailed(id, full, buildTab, isBuild(id, full, buildStore.number), onBuildFinished);
  }

  $effect(() => { const v = buildStore.view; if (v && selected) untrack(() => keepBuild(mem, selected!, v)); });
  let visible = $state(!hidden());
  $effect(() => on(document, 'visibilitychange', () => (visible = !hidden())));
  // The open build runs and the window shows (hidden: nothing): status + stages every 3 s while they change, then less often (≤ 30 s; ≤ 60 s waiting for input).
  $effect(() => {
    if (!visible || !buildStore.view?.detail.building || !selected || buildStore.number === null) return;
    const id = ctrl.id;
    const full = selected;
    const n = buildStore.number;
    const ms = Math.min(inputs.pending.length ? 60_000 : 30_000, 3000 * 2 ** (buildStore.missed + Math.max(0, buildStore.quiet - 2)));
    const t = setTimeout(
      () => void buildStore.loadLive(id, full, n, buildTab, isBuild(id, full, n), onBuildFinished),
      ms,
    );
    return () => clearTimeout(t);
  });

  // While visible: the strip (details with the popover open), the open job's builds, the tree and the pins.
  $effect(() => {
    const id = ctrlKey;
    const p = startConsoleLive(
      {
        strip: (signal) => statusStore.load(id, !!popAnchor, isCtrl(id), signal).then(() => !statusStore.error),
        pins: () => pane.loadPins(true),
        builds: () => loadJobBuilds(true),
        tree: () => treeStore.refresh(id, isCtrl(id), selected),
      },
      isPageActive,
    );
    return () => p.stop();
  });
  useResourceSync({ kinds: ['jenkins_pin'], refetch: () => pane.loadPins() });
  useResourceSync({ kinds: ['jenkins_controller'], refetch: () => reloadEnvConfig(ctrl.id), ignoreOwn: true });

  function startBuild(): void {
    if (!selected || !jobView) return;
    if (jobView.parameters.length > 0) { paramsError = ''; paramsOpen = true; }
    else void confirmBuild({});
  }

  async function confirmBuild(values: Record<string, string>): Promise<void> {
    const targetCtrl = ctrl;
    const full = selected;
    if (!full || !jobView || paramsBusy) return;
    const schema = JSON.stringify(jobView.parameters), launch = paramsBusy = Symbol();
    const current = () => mounted && paramsBusy === launch && ctrl.id === targetCtrl.id && ctrl.url === targetCtrl.url
      && ctrl.environment === targetCtrl.environment && selected === full && JSON.stringify(jobView?.parameters) === schema;
    paramsError = '';
    try {
      const r = await runStartBuild(targetCtrl, full, jobView.parameters, values, current);
      if (!r || !mounted) return;
      toasts.success('Build queued', `${full} on ${targetCtrl.name}`);
      if (!current()) return;
      paramsOpen = false;
      void statusStore.load(targetCtrl.id, !!popAnchor, isCtrl(targetCtrl.id));
      if (r.queue_id !== undefined) follow(full, r.queue_id, targetCtrl.id);
    } catch (e) {
      if (current() && paramsOpen) paramsError = e;
      else reportAction(e, `Couldn’t start ${full}`);
    } finally {
      if (paramsBusy === launch) paramsBusy = null;
    }
  }

  function follow(full: string, item: number, controllerId: string): void {
    stopQueueFollow();
    stopCorrelate();
    const owner: Poller = queuePoller = startQueueFollow(controllerId, item, {
      isActive: () => mounted && ctrl.id === controllerId && selected === full,
      onUpdate: (state, first) => {
        if (first) announce(`${full} is queued`);
        queued = { controllerId, job: full, queueId: item, state, timedOut: false };
      },
      onBuild: async (buildNumber) => {
        queued = null;
        await loadJobBuilds();
        if (owner !== queuePoller || !mounted || ctrl.id !== controllerId || selected !== full) return;
        await openBuild(buildNumber, false);
        if (mounted && ctrl.id === controllerId) void statusStore.load(controllerId, !!popAnchor, isCtrl(controllerId));
      },
      onCancelled: () => {
        queued = null;
        toasts.info('The queued build was canceled', full);
      },
      onTimeout: () => {
        if (queued && queued.controllerId === controllerId && queued.job === full && queued.queueId === item) {
          queued = { ...queued, timedOut: true };
        }
      },
      onError: (e) => {
        queued = null;
        toastError('Couldn’t follow the queued build', e);
      },
    });
  }

  function correlateNewBuild(opts: { controllerId: string; controllerName: string; controllerUrl: string; job: string; sourceNumber: number; minNumber: number; kind: 'rebuild' | 'replay' }): void {
    stopCorrelate();
    stopQueueFollow();
    const owner: Poller = correlatePoller = startBuildCorrelate({
      ...opts,
      isActive: () => mounted && ctrl.id === opts.controllerId && selected === opts.job,
      onBuild: async (buildNumber) => {
        await loadJobBuilds();
        if (owner === correlatePoller && mounted && ctrl.id === opts.controllerId && selected === opts.job) await openBuild(buildNumber, false);
      },
      onQueue: (queueId) => follow(opts.job, queueId, opts.controllerId),
      onTimeout: () => {
        if (opts.kind === 'replay') replayedUnseen(opts.job, opts.controllerName, opts.controllerUrl);
      },
    });
  }

  async function abort(): Promise<void> {
    const targetCtrl = ctrl;
    const full = selected;
    const n = buildStore.number;
    if (!full || n === null) return;
    await runAbort({
      targetCtrl, full, number: n,
      stillTarget: () => isBuild(targetCtrl.id, full, n)() && ctrl.url === targetCtrl.url && ctrl.environment === targetCtrl.environment,
      onSent: () =>
        timers.schedule(() => {
          if (isBuild(targetCtrl.id, full, n)()) {
            void buildStore.loadLive(targetCtrl.id, full, n, buildTab, isBuild(targetCtrl.id, full, n), onBuildFinished);
          }
        }, 1000),
    });
  }

  async function rebuild(): Promise<void> {
    const targetCtrl = ctrl;
    const full = selected;
    const n = buildStore.number;
    if (!full || n === null) return;
    await runRebuild({
      targetCtrl, full, number: n,
      latestBuild: () => Math.max(n, jobView?.builds[0]?.number ?? n),
      stillTarget: () => mounted && ctrl.id === targetCtrl.id && ctrl.url === targetCtrl.url && ctrl.environment === targetCtrl.environment && selected === full && buildStore.number === n,
      onQueued: (queueId, before) => {
        void statusStore.load(targetCtrl.id, !!popAnchor, isCtrl(targetCtrl.id));
        if (queueId !== undefined) follow(full, queueId, targetCtrl.id);
        else {
          correlateNewBuild({ controllerId: targetCtrl.id, controllerName: targetCtrl.name, controllerUrl: targetCtrl.url, job: full, sourceNumber: n, minNumber: before + 1, kind: 'rebuild' });
        }
      },
    });
  }

  async function scan(mb: string): Promise<void> {
    const targetCtrl = ctrl;
    const targetJob = mb;
    await runRepoScan({
      targetCtrl,
      targetJob,
      stillController: () => isCtrl(targetCtrl.id)() && ctrl.url === targetCtrl.url && ctrl.environment === targetCtrl.environment,
      onStarted: () =>
        timers.schedule(() => {
          if (!isCtrl(targetCtrl.id)()) return;
          const node = findJob(treeStore.tree, targetJob);
          if (node) {
            node.children = undefined;
            node.children_has_more = false;
            node.children_next_offset = undefined;
          }
          void loadTree();
        }, 4000),
    });
  }

  $effect(() => {
    const p = jenkinsOpen.pending;
    const cur = ctrlKey;
    if (!p) return;
    untrack(() => {
      if (p.controller !== cur) {
        if (controllers.some((c) => c.id === p.controller)) onselect(p.controller);
        else jenkinsOpen.take(p.controller);
        return;
      }
      const req = jenkinsOpen.take(cur);
      if (req) void openRequest(req);
    });
  });

  async function openRequest(req: JenkinsOpenRequest): Promise<void> {
    const request = ++requestSeq;
    handedOff = phoneOpen = true;
    await selectJob(req.job, req.number);
    if (mounted && request === requestSeq && ctrl.id === req.controller && selected === req.job && !req.inspectOnly && req.number === undefined) followNew(req.job, ctrl, req);
  }

  /** A build started elsewhere (Replay) without its number yet: follow its
   *  queue item, else find it by its cause, else say it ran. */
  function followNew(full: string, c: JenkinsController, r: { queue_id?: number; next_build_number?: number; replay_base?: number }): void {
    if (r.queue_id !== undefined) follow(full, r.queue_id, c.id);
    else if (r.replay_base !== undefined) {
      const minNumber = r.next_build_number ?? r.replay_base + 1;
      correlateNewBuild({ controllerId: c.id, controllerName: c.name, controllerUrl: c.url, job: full, sourceNumber: r.replay_base, minNumber, kind: 'replay' });
    } else replayedUnseen(full, c.name, c.url);
  }

  function replayStarted(
    full: string,
    r: { queue_id?: number; number?: number; next_build_number?: number; replay_base?: number },
  ): void {
    const targetCtrl = ctrl;
    void statusStore.load(targetCtrl.id, !!popAnchor, isCtrl(targetCtrl.id));
    toasts.success('Replay started', whereText(full, targetCtrl.name));
    if (r.number !== undefined) {
      void loadJobBuilds().then(() => {
        if (mounted && ctrl.id === targetCtrl.id && selected === full) void openBuild(r.number!, false);
      });
    } else followNew(full, targetCtrl, r);
  }

  function replayedUnseen(full: string, ctrlName = ctrl.name, ctrlUrl = ctrl.url): void {
    void loadJobBuilds();
    toasts.push(
      'info',
      'Replayed — Otto could not load the new build yet',
      `It appears in ${full}’s builds on ${ctrlName} once Jenkins lists it.`,
      8000,
      { action: { label: 'Open in Jenkins', run: () => void openExternal(jobUrl(full, ctrlUrl)) } },
    );
  }

  const multibranch = $derived(
    selected && findJob(treeStore.tree, parentOf(selected))?.kind === 'multibranch' ? parentOf(selected) : null,
  );

  function more(): MenuItem[] {
    const owner = ctrl, full = selected, n = buildStore.number;
    const current = () => mounted && owner === ctrl && full === selected && n === buildStore.number;
    const items: MenuItem[] = viewport.isPhone && mayBuild && job && !isContainer(job) ? [{ label: jobView?.parameters.length ? 'Build…' : 'Build', icon: 'play', action: () => current() && startBuild() }] : []; // phone: the header is ⋯ only
    if (selected && buildStore.view && mayBuild) {
      if (buildStore.view.detail.building) items.push({ label: `Abort #${buildStore.view.detail.number}…`, icon: 'stop', danger: true, action: () => current() && buildStore.view?.detail.building && void abort() });
      if (job?.kind === 'pipeline') items.push({ label: `Rebuild #${buildStore.view.detail.number}…`, icon: 'refresh', action: () => current() && void rebuild() });
      if (job?.kind === 'pipeline') items.push({ label: `Replay #${buildStore.view.detail.number}…`, icon: 'play', action: () => current() && (replayOpen = true) });
    }
    if (multibranch && canEdit) items.push({ label: 'Scan repository now…', icon: 'refresh', action: () => current() && void scan(multibranch) });
    if (selected) {
      const url = buildStore.number !== null ? `${jobUrl(selected)}${buildStore.number}/` : jobUrl(selected);
      if (items.length) items.push({ separator: true });
      const pinned = pane.pinnedHere.has(selected);
      items.push({ label: pinned ? 'Unpin' : 'Pin', icon: 'pin', action: () => current() && void pane.togglePin(selected!, !pinned) });
      // A linked job edits its link from the Environments tab.
      if (canEdit && job && !isContainer(job) && !hasEnvironments(ctrl.id, selected)) items.push({ label: 'Link deploy repository…', icon: 'link', action: () => current() && (linkOpen = true) });
      items.push({ label: 'Open in Jenkins', icon: 'external', action: () => void openExternal(url) });
      items.push({ label: 'Copy link', icon: 'link', action: () => void copyWithToast(url, 'Link') });
    }
    if (items.length) items.push({ separator: true });
    if (viewport.navDrawer && phoneItems) items.push(...phoneItems());
    items.push({ label: 'Connections…', icon: 'pipeline', action: onmanage });
    return items;
  }

</script>

{#snippet primaryAction()}
  {#if inputs.pending.length && canEdit}<button type="button" class="btn" class:primary={!viewport.isPhone} onclick={() => inputs.review()} data-testid="jk-review-input">Review approval…</button>
  {:else if mayBuild && job && !isContainer(job)}<button type="button" class="btn primary" onclick={startBuild} data-testid="jk-build-btn">{jobView?.parameters.length ? 'Build…' : 'Build'}</button>{/if}
{/snippet}

<div class="jk" class:prod data-testid="jenkins-console">
  <PageHeader title="CI/CD" icon="pipeline" class="jk-topbar" {more}>
    {#snippet badge()}
      {#if !viewport.navDrawer}{@render switcher?.()}{/if}
      <EnvBadge env={ctrl.environment} />
    {/snippet}
    {#snippet actions()}{#if !viewport.isPhone}{@render primaryAction()}{/if}{/snippet}
  </PageHeader>
  {#if jobView && buildStore.view && ReportLink.component}<ReportLink.component />{/if}
  {@render connectionNotice?.()}
  <PageBody fill padded={false}>
    {#if treeStore.loading || (treeStore.error && treeStore.tree.length === 0)}
      <LoadState variant="page" empty what="the jobs on {ctrl.name}" loading={treeStore.loading} error={treeStore.error} onretry={() => void loadTree(true)}>
        {#snippet errorActions()}{#if onedit}<button type="button" class="btn ci-edit" onclick={onedit}>Edit connection…</button>{/if}{/snippet}
      </LoadState>
    {:else}
      <ListDetail module="ci" legacy={{ w: 'otto.pane.jenkins.list.w' }} name="Jobs" open={phoneOpen} onback={() => (phoneOpen = false)} empty={treeStore.tree.length === 0} title={selected ? jobLabel(selected).split('/').pop() : undefined}>
        {#snippet list()}
          <JobsPane
            controller={ctrl.id}
            {pane}
            tree={treeStore}
            status={statusStore}
            {selected} selectedNumber={buildStore.number}
            isCurrent={isCtrl(ctrl.id)}
            onopen={(full, n) => {
              phoneOpen = true;
              if (full !== selected || (n !== undefined && n !== buildStore.number)) void selectJob(full, n);
            }}
            onretrytree={() => void loadTree(false)}
            onrefresh={() => void loadTree()}
            onfind={(q) => (findQuery = q)}
            onstrip={(anchor) => {
              popAnchor = anchor;
              void statusStore.load(ctrl.id, true, isCtrl(ctrl.id));
            }}
            onscan={canEdit ? (mb) => void scan(mb) : undefined}
            jobUrl={(full) => jobUrl(full)}
          />
        {/snippet}

        {#if treeStore.tree.length === 0}
          <EmptyState
            variant="page"
            icon="pipeline"
            title="No jobs on {ctrl.name}"
            body="Jenkins shows “{ctrl.username}” no jobs. Create one in Jenkins, or connect with a user that can see them."
            actionLabel="Open in Jenkins"
            actionKind="secondary"
            onaction={() => void openExternal(ctrl.url)}
          />
        {:else if !selected}
          <EmptyState variant="page" icon="pipeline" title="Pick a job" body="Choose a job in the list to see its builds." />
        {:else if jobError && !buildStore.view}
          <LoadState variant="page" empty what={selected} error={jobError} onretry={() => void loadJob(buildStore.number ?? undefined, false, false)} />
        {:else if !jobView && !buildStore.view}
          <LoadState variant="page" empty what={selected} loading />
        {:else}
          {#if note}
            <p class="queued" data-testid="jk-note"><Icon name="info" size={13} /> <span>{note}</span></p>
          {/if}
          {#if jobError && buildStore.view}
            <div class="inline-banner" data-testid="jk-job-error-banner">
              <LoadState variant="compact" what="the build list" error={jobError} empty={false} onretry={() => void loadJob(buildStore.number ?? undefined, false, true)} />
            </div>
          {/if}
          {#if canEdit && jobView?.can_build_error}
            <div class="inline-banner" data-testid="jk-canbuild-error">
              <LoadState variant="compact" what="Build permission" loading={canBuildRetrying} error={canBuildRetrying ? '' : jobView.can_build_error} empty={false} onretry={() => void retryCanBuild()} />
            </div>
          {/if}
          {#if buildStore.missed > 0 && buildStore.view}
            <p class="queued" title={buildStore.missedError} use:announceShown={{ text: `Reconnecting to ${ctrl.name}` }} data-testid="jk-reconnecting"><span class="spinner" style:--spinner-size="12px" aria-hidden="true"></span> Reconnecting to {ctrl.name}… The build below is as of the last answer.</p>
          {/if}
          {#if visibleQueued}
            <p class="queued" data-testid="jk-queued">
              <Icon name="clock" size={13} />
              {#if visibleQueued.timedOut}
                <span>Still queued after 10 min ({visibleQueued.state.why ?? 'waiting for an executor'}).</span>
                <button type="button" class="btn link small" onclick={() => follow(visibleQueued.job, visibleQueued.queueId, visibleQueued.controllerId)}>Check again</button>
              {:else}
                <span>Queued: {visibleQueued.state.why ?? 'waiting for an executor'}</span>
              {/if}
            </p>
          {/if}
          {#if jobView && jobView.builds.length === 0 && buildStore.number === null}
            {#if !visibleQueued}
              <EmptyState
                variant="page"
                icon="pipeline"
                title="No builds of {selected} yet"
                body={mayBuild ? 'Build it to see its stages and log here.' : 'Nothing has run here yet.'}
                actionLabel={mayBuild ? 'Build' : undefined}
                onaction={mayBuild ? startBuild : undefined}
              />
            {/if}
          {:else if buildStore.viewError}
            <LoadState variant="page" empty what="build #{buildStore.number}" error={buildStore.viewError} onretry={() => { if (buildStore.number !== null && selected) void buildStore.loadBuild(ctrl.id, selected, buildStore.number, buildTab, true, isBuild(ctrl.id, selected, buildStore.number), onBuildFinished); }} />
          {:else if !buildStore.view}
            <LoadState variant="page" empty what="build #{buildStore.number}" loading />
          {:else}
            <BuildPage {inputs} phoneAction={primaryAction} controllerName={ctrl.name} controllerWorkspace={ctrl.workspace_id} oninspect={() => (phoneOpen = true)}
              controller={ctrl.id}
              job={selected}
              builds={jobView?.builds ?? []}
              recent={historyStore.recent?.rows ?? []}
              facts={historyStore.facts(buildStore.view.detail.number)}
              view={buildStore.view} refreshing={buildStore.refreshing > 0}
              stage={buildStore.stage}
              tab={buildTab}
              ontab={(t) => {
                buildTab = t;
                setJenkinsViewState(ctrl.id, { tab: t });
                onOpen((f, _n, cur) => buildStore.ensureTabData(t, ctrl.id, f, cur))();
              }}
              onstage={(s) => {
                buildStore.stage = s;
                setJenkinsViewState(ctrl.id, { job: selected, number: buildStore.number, stageId: s?.id ?? null });
              }}
              onpick={(n) => void openBuild(n)}
              buildUrl="{jobUrl(selected)}{buildStore.view.detail.number}/"
              ondiagnose={() => (diagnoseFor = { job: selected!, number: buildStore.view!.detail.number })}
              onretrystages={onOpen((f, n, cur) => void buildStore.retryStages(ctrl.id, f, n, cur))}
              stagesRetrying={buildStore.stagesRetrying}
              onretrytests={onOpen((f, n, cur) => void buildStore.loadTestsPage(ctrl.id, f, n, 0, false, cur))}
              testsLoading={buildStore.testsLoading}
              onmoretests={onOpen((f, n, cur) => {
                const next = buildStore.view?.tests?.next_suite_offset;
                if (next !== undefined) void buildStore.loadTestsPage(ctrl.id, f, n, next, true, cur);
              })}
              testsLoadingMore={buildStore.testsLoadingMore}
              extrasLoading={buildStore.extrasLoading}
              extrasError={buildStore.extrasError}
              onretryextras={onOpen((f, n, cur) => void buildStore.loadExtras(ctrl.id, f, n, cur))}
            />
          {/if}
        {/if}
        {#snippet detail()}
          {#if diagnoseFor && Diagnose.component}
            {#key `${diagnoseFor.job}#${diagnoseFor.number}`}
              <Diagnose.component controller={ctrl} job={diagnoseFor.job} number={diagnoseFor.number} onclose={() => (diagnoseFor = null)} />
            {/key}
          {/if}
        {/snippet}
      </ListDetail>
    {/if}
  </PageBody>
</div>

{#if findQuery !== null && FindBuilds.component}
  <FindBuilds.component
    controller={ctrl}
    query={findQuery}
    onopen={(hit) => {
      findQuery = null;
      jenkinsOpen.open({ controller: hit.controller_id, job: hit.job, number: hit.number });
    }}
    onclose={() => (findQuery = null)}
  />
{/if}
{#if paramsOpen && selected && jobView}
  {#key JSON.stringify(jobView.parameters)}
    <ParamsModal job={selected} params={jobView.parameters} busy={!!paramsBusy} error={paramsError} onsubmit={(v) => void confirmBuild(v)} onclose={() => { paramsOpen = false; paramsError = ''; }} />
  {/key}
{/if}
{#if linkOpen && selected && LinkEditor.component}
  <LinkEditor.component controller={ctrl.id} job={selected} onclose={() => (linkOpen = false)} />
{/if}
{#if replayOpen && selected && buildStore.number !== null && Replay.component}
  <Replay.component controller={ctrl} script={null} job={selected} number={buildStore.number} onclose={() => (replayOpen = false)} onstarted={replayStarted} />
{/if}
{#if popAnchor && (statusStore.status || statusStore.error)}
  <QueuePopover
    status={statusStore.status}
    loading={statusStore.loading}
    error={statusStore.error}
    onretry={() => void statusStore.load(ctrl.id, true, isCtrl(ctrl.id))}
    onmorequeue={() => void statusStore.loadMore(ctrl.id, 'queue', isCtrl(ctrl.id))}
    onmoreagents={() => void statusStore.loadMore(ctrl.id, 'agents', isCtrl(ctrl.id))}
    loadingMore={statusStore.loadingMore}
    anchor={popAnchor}
    onclose={() => (popAnchor = null)}
  />
{/if}

<style>
  .jk { display: flex; flex-direction: column; height: 100%; min-height: 0; }
  .jk.prod :global(.jk-topbar) { box-shadow: inset 0 2px 0 color-mix(in srgb, var(--danger) 60%, transparent); }
  .inline-banner { padding: 4px 16px; border-bottom: 1px solid var(--separator); }
  .queued { display: flex; align-items: center; gap: 6px; margin: 0; padding: 8px 16px; font-size: var(--fs-s); color: var(--text-dim); border-bottom: 1px solid var(--separator); }
  .jk :global(.bottom .action .btn) { min-block-size: 44px; }
</style>
