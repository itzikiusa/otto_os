<script lang="ts">
  // The Jenkins console (design jenkins-devops.md §3 "Jenkins page", layer 4),
  // the CI page's Jenkins provider (../providers.ts; the page shell CiPage
  // owns which controller is selected and its switcher): virtualized job tree,
  // queue/agents strip & popover, and build page. The CI/CD redesign (DESIGN
  // §3, §6): the jobs pane's Waiting / Pinned / Recent groups, kept state per
  // connection and window (jenkinsViewState.ts — reload and restart too), the
  // stores kept in page memory per connection (jenkinsPageMemory.ts) so a
  // return paints at once and refreshes after paint, the landing rule, and
  // Find builds (⌘K, or the filter's text + Tab).
  import { untrack, type Snippet } from 'svelte';
  import { registry } from '../../../lib/commands.svelte';
  import PageHeader from '../../../lib/components/PageHeader.svelte';
  import PageBody from '../../../lib/components/PageBody.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import EnvBadge from '../../../lib/components/EnvBadge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import ListDetail from '../../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../../lib/components/side/ListPane.svelte';
  import type { MenuItem } from '../../../lib/contextmenu.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { recallSelection, rememberSelection } from '../../../lib/lastSelection';
  import { confirmProd, isProdEnv } from '../../../lib/confirmProd';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import { copyWithToast } from '../../../lib/clipboard';
  import { openExternal } from '../../../lib/external';
  import { announce, announceShown } from '../../../lib/announce.svelte';
  import { pollWhileVisible, type Poller } from '../../../lib/poll';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { jenkinsApi } from '../../../lib/api/jenkins';
  import type { JenkinsController, JenkinsJobExt, JenkinsJobViewExt, JenkinsPin } from '../../../lib/api/types';
  import { jenkinsExtApi } from './jenkinsExtApi';
  import { JenkinsStatusStore } from './jenkinsStatusStore.svelte';
  import { pageMemory, pinMemory } from './jenkinsPageMemory';
  import type { GroupEntry } from './jobGroups';
  import { runAbort, runRebuild, runRepoScan, whereText } from './jenkinsActions';
  import { startBuildCorrelate, startQueueFollow, TimerBag, type ScopedQueue } from './jenkinsFollowers';
  import BuildPage from './BuildPage.svelte';
  import JenkinsJobTree from './JenkinsJobTree.svelte';
  import ParamsModal from './ParamsModal.svelte';
  import QueuePopover from './QueuePopover.svelte';
  import { findJob, isContainer, jobLabel, landingJob, parentOf } from './jenkinsModel';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { jenkinsOpen, type JenkinsOpenRequest } from '../../../lib/jenkins/jenkinsOpen.svelte';
  import {
    getJenkinsLanding,
    getJenkinsViewState,
    setJenkinsLanding,
    setJenkinsViewState,
    touchRecent,
    type JenkinsBuildTab,
    type JobGroup,
    type RecentJob,
  } from './jenkinsViewState';

  // Replay (design §4 layer 3) and Diagnose (layer 4) load as their own chunks.
  const Replay = lazyComponent(() => import('../../../lib/jenkins/ReplayModal.svelte'));
  const Diagnose = lazyComponent(() => import('./JenkinsDiagnoseAside.svelte'));
  const FindBuilds = lazyComponent(() => import('./FindBuilds.svelte'));

  interface Props {
    connections: JenkinsController[];
    selected: string;
    onselect: (id: string) => void;
    onmanage: () => void;
    switcher?: Snippet;
  }
  let { connections: controllers, selected: ctrlId, onselect, onmanage, switcher }: Props = $props();

  const hidden = () => document.visibilityState === 'hidden';
  const ctrl = $derived(controllers.find((c) => c.id === ctrlId) ?? controllers[0]);
  const ctrlKey = $derived(ctrl.id);
  const prod = $derived(isProdEnv(ctrl.environment));
  const canEdit = $derived(auth.can('ci', 'edit'));

  let mounted = true;
  // Per connection, kept across mounts (page memory): a return paints at once.
  const mem = $derived(pageMemory(ctrlKey));
  const treeStore = $derived(mem.tree);
  const buildStore = $derived(mem.build);
  const historyStore = $derived(mem.history);
  const statusStore = new JenkinsStatusStore();
  const timers = new TimerBag();
  /** Work that must not hold up the first paint of a return: after the frame. */
  const afterPaint = (fn: () => void) => requestAnimationFrame(() => timers.schedule(fn, 0));

  let filter = $state('');
  let collapsed = $state<JobGroup[]>([]);
  const collapsedSet = $derived(new Set(collapsed));
  let listScroll = $state(0);
  let recents = $state.raw<RecentJob[]>([]);
  let pins = $state.raw<JenkinsPin[]>(pinMemory.pins ?? []);
  let pinsReady: Promise<void> = Promise.resolve();
  let landing = $state(getJenkinsLanding());
  /** One line above the build: the saved build is gone, the newest is shown. */
  let note = $state('');
  /** Find builds is open, with this first query. */
  let findQuery = $state<string | null>(null);
  let selected = $state<string | null>(null);
  let jobView = $state<JenkinsJobViewExt | null>(null);
  let jobError = $state('');
  let canBuildRetrying = $state(false);
  let buildTab = $state<JenkinsBuildTab>('log');
  let queued = $state<ScopedQueue | null>(null);
  let queuePoller: Poller | null = null;
  let correlatePoller: Poller | null = null;

  let phoneOpen = $state(false);
  let paramsOpen = $state(false);
  let paramsBusy = $state(false);
  let paramsError = $state('');
  let popAnchor = $state<HTMLElement | null>(null);
  let replayOpen = $state(false);
  let diagnoseFor = $state<{ job: string; number: number } | null>(null);
  let handedOff = false;

  const job = $derived(selected ? findJob(treeStore.tree, selected) : null);
  const mayBuild = $derived(canEdit && !!jobView?.can_build);
  const visibleQueued = $derived(
    queued && queued.controllerId === ctrl.id && queued.job === selected ? queued : null,
  );

  const isCtrl = (id: string) => () => mounted && ctrl.id === id;
  const isBuild = (id: string, full: string, n: number) => () =>
    mounted && ctrl.id === id && selected === full && buildStore.number === n;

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

  function jobUrl(full: string, baseUrl = ctrl.url): string {
    return baseUrl + full.split('/').map((s) => `job/${encodeURIComponent(s)}/`).join('');
  }

  function onBuildFinished(): void {
    void loadJobBuilds();
    void loadTree();
  }

  // ---- pins, groups, kept pane state ----

  /** Every connection's pins (the Pinned group shows them all, others labelled);
   *  `refresh` on the strip's existing 15 s tick refreshes pinned jobs' facts. */
  function loadPins(refresh = false): Promise<void> {
    pinsReady = jenkinsApi
      .pins(undefined, refresh)
      .then((p) => {
        if (mounted) pins = pinMemory.pins = p;
      })
      .catch(() => {
        /* keep the last list; the group is a convenience */
      });
    return pinsReady;
  }

  const pinnedHere = $derived(new Set(pins.filter((p) => p.controller_id === ctrl.id).map((p) => p.job)));

  async function togglePin(full: string, on: boolean): Promise<void> {
    const before = pins;
    pins = pinMemory.pins = on
      ? [...pins, { controller_id: ctrl.id, controller_name: ctrl.name, job: full, created_at: new Date().toISOString(), last_build: undefined }]
      : pins.filter((p) => !(p.controller_id === ctrl.id && p.job === full));
    try {
      if (on) await jenkinsApi.pin(ctrl.id, full);
      else await jenkinsApi.unpin(ctrl.id, full);
    } catch (e) {
      if (mounted) pins = pinMemory.pins = before;
      toastError(on ? `Couldn’t pin ${jobLabel(full)}` : `Couldn’t unpin ${jobLabel(full)}`, e);
    }
  }

  const groupData = $derived.by(() => {
    const here = (p: JenkinsPin) => p.controller_id === ctrl.id;
    return {
      // SLOT (builder jinput): builds paused on an input step, from its cheap
      // per-controller "waiting" read — GroupEntry { job, number, note:
      // 'Waiting for input', at }. Empty until it is wired.
      waiting: [] as GroupEntry[],
      pinned: pins.map<GroupEntry>((p) => ({
        job: p.job,
        build: p.last_build ?? (here(p) ? findJob(treeStore.tree, p.job)?.last_build : undefined) ?? null,
        at: p.last_build?.timestamp,
        where: here(p) ? undefined : p.controller_name,
        controller: here(p) ? undefined : p.controller_id,
      })),
      recent: recents.map<GroupEntry>((r) => ({
        job: r.job,
        build: findJob(treeStore.tree, r.job)?.last_build ?? (r.number !== null ? { number: r.number, result: r.result, building: r.building, timestamp: r.at, duration_ms: 0 } : null),
        at: r.at,
      })),
    };
  });

  /** Leaf jobs the tree holds (the All jobs count). */
  const allCount = $derived.by(() => {
    let n = 0;
    const walk = (list: readonly JenkinsJobExt[]): void => {
      for (const j of list) {
        if (!isContainer(j)) n++;
        if (j.children) walk(j.children);
      }
    };
    walk(treeStore.tree);
    return n;
  });

  function openEntry(en: GroupEntry): void {
    if (en.controller) {
      jenkinsOpen.open({ controller: en.controller, job: en.job, number: en.number ?? undefined });
      return;
    }
    phoneOpen = true;
    if (en.job !== selected || (en.number != null && en.number !== buildStore.number)) void selectJob(en.job, en.number ?? undefined);
  }

  function toggleGroup(g: JobGroup): void {
    collapsed = collapsedSet.has(g) ? collapsed.filter((x) => x !== g) : [...collapsed, g];
    setJenkinsViewState(ctrl.id, { collapsed });
  }

  // Phone: which level is shown is kept too (the back control keeps the list's
  // scroll: both levels stay mounted).
  $effect(() => {
    const open = phoneOpen;
    untrack(() => setJenkinsViewState(ctrl.id, { phoneBuild: open }));
  });

  // ⌘K: Find builds while the page is open.
  $effect(() =>
    registry.register('ci-console', [
      { id: 'ci.find-builds', title: 'Find builds…', group: 'CI/CD', keywords: 'jenkins search build version branch commit parameter person', run: () => (findQuery = filter.trim()) },
    ]),
  );

  // Mount or a controller switch restores that controller's kept view: from
  // page memory when it still holds the saved build (painted at once, refreshed
  // after the frame), else from the saved place (reload / restart), else the
  // landing rule.
  $effect(() => {
    const id = ctrlKey;
    untrack(() => {
      stopQueueFollow(true);
      stopCorrelate();
      timers.clear();
      statusStore.reset();
      const saved = getJenkinsViewState(id);
      filter = saved?.filter ?? '';
      collapsed = saved?.collapsed ?? [];
      listScroll = saved?.listScroll ?? 0;
      recents = saved?.recents ?? [];
      buildTab = saved?.tab ?? 'log';
      note = '';
      paramsOpen = false;
      paramsBusy = false;
      paramsError = '';
      diagnoseFor = null;
      replayOpen = false;
      handedOff = jenkinsOpen.pending?.controller === id;
      jobError = '';
      canBuildRetrying = false;
      const warm =
        !handedOff &&
        !!saved?.job &&
        treeStore.tree.length > 0 &&
        mem.jobView?.job === saved.job &&
        !!buildStore.view &&
        buildStore.number === saved.number;
      if (warm) {
        selected = saved.job;
        jobView = mem.jobView!.view;
        phoneOpen = saved.phoneBuild;
        afterPaint(() => {
          if (!isCtrl(id)()) return;
          void loadTree(false);
          void loadJobBuilds();
          void loadPins();
          void statusStore.load(id, false, isCtrl(id));
        });
        return;
      }
      for (const f of saved?.open ?? []) treeStore.open.add(f);
      buildStore.resetAll(saved?.stageId);
      selected = null;
      jobView = null;
      phoneOpen = !!saved?.job && !!saved.phoneBuild;
      void loadPins();
      if (!handedOff && saved?.job) {
        void selectJob(saved.job, saved.number ?? undefined, { restoring: true, restoreStageId: saved.stageId });
      }
      void loadTree(true);
      void statusStore.load(id, false, isCtrl(id));
    });
  });

  async function loadTree(land = false): Promise<void> {
    const id = ctrl.id;
    const loaded = await treeStore.load(id, isCtrl(id));
    if (!loaded || !land || handedOff || !mounted || ctrl.id !== id) return;
    if (selected) {
      void treeStore.loadAncestors(id, selected, isCtrl(id));
      return;
    }
    void reopenFolders(id);
    const saved = getJenkinsViewState(id);
    if (saved?.job) {
      void selectJob(saved.job, saved.number ?? findJob(loaded, saved.job)?.last_build?.number, {
        restoring: true,
        restoreStageId: saved.stageId,
      });
      return;
    }
    await pinsReady;
    if (!mounted || ctrl.id !== id || selected || handedOff) return;
    const waiting = groupData.waiting.map((e) => e.job);
    const pinned = pins.filter((p) => p.controller_id === id).map((p) => p.job);
    const full = landingJob(loaded, waiting, pinned, recallSelection(`jenkins.job.${id}`), landing);
    if (full) void selectJob(full, groupData.waiting.find((e) => e.job === full)?.number ?? findJob(loaded, full)?.last_build?.number);
  }

  /** After a reload the kept open folders are open but not read: read them,
   *  parents first (a deeper one appears once its parent is read). */
  async function reopenFolders(id: string): Promise<void> {
    for (const f of [...treeStore.open].sort((a, b) => a.length - b.length)) {
      const node = findJob(treeStore.tree, f);
      if (!isCtrl(id)()) return;
      if (node && isContainer(node) && !node.children) await treeStore.loadFolder(id, node, isCtrl(id));
    }
  }

  async function selectJob(
    full: string,
    pick?: number,
    opts?: { restoring?: boolean; restoreStageId?: string | null | undefined },
  ): Promise<void> {
    const id = ctrl.id;
    if (queued && (queued.controllerId !== id || queued.job !== full)) stopQueueFollow(true);
    stopCorrelate();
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
    jobView = null;
    jobError = '';
    note = '';
    canBuildRetrying = false;
    buildStore.resetAll(buildStore.pendingStageId);
    void historyStore.open(id, full, () => isCtrl(id)() && selected === full);
    if (pick !== undefined) {
      await Promise.all([loadJob(pick, opts?.restoring, true), openBuild(pick, true, opts?.restoring)]);
      // A kept build Jenkins no longer has: the job's newest, with a note.
      const newest = jobView?.builds[0]?.number;
      if (opts?.restoring && buildStore.missing && newest !== undefined && newest !== pick && isCtrl(id)() && selected === full) {
        note = `Build #${pick} is no longer on Jenkins — showing #${newest}, the newest.`;
        await openBuild(newest);
      }
      return;
    }
    await loadJob(undefined, opts?.restoring, false);
  }

  async function loadJob(pick?: number, restoring = false, buildPrestarted = false): Promise<void> {
    const id = ctrl.id;
    const full = selected;
    if (!full) return;
    try {
      const v = await jenkinsExtApi.job(id, full);
      if (!mounted || ctrl.id !== id || selected !== full) return;
      jobView = v;
      mem.jobView = { job: full, view: v };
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
    buildStore.prepareOpen(ctrl.id, selected, n, restoring);
    if (n === null || !selected) return;
    const id = ctrl.id;
    const full = selected;
    await buildStore.loadBuild(id, full, n, buildTab, land, isBuild(id, full, n), onBuildFinished);
    const d = buildStore.view?.detail;
    if (d && isBuild(id, full, n)()) recents = touchRecent(id, { job: full, number: d.number, result: d.result ?? null, building: d.building });
  }

  async function loadJobBuilds(): Promise<void> {
    const id = ctrl.id;
    const full = selected;
    if (!full) return;
    try {
      const v = await jenkinsExtApi.job(id, full);
      if (mounted && ctrl.id === id && selected === full) {
        jobView = v;
        mem.jobView = { job: full, view: v };
        void historyStore.open(id, full, () => isCtrl(id)() && selected === full, false);
      }
    } catch {
      /* keep last good build list */
    }
  }

  // While the open build runs: poll lightweight status + stages (3 s visible, 5 s hidden).
  $effect(() => {
    if (!buildStore.view?.detail.building || !selected || buildStore.number === null) return;
    const id = ctrl.id;
    const full = selected;
    const n = buildStore.number;
    const ms = Math.min(30_000, (hidden() ? 5000 : 3000) * 2 ** buildStore.missed);
    const t = setTimeout(
      () => void buildStore.loadLive(id, full, n, buildTab, isBuild(id, full, n), onBuildFinished),
      ms,
    );
    return () => clearTimeout(t);
  });

  // Strip refreshes every 15 s while visible: count projection when popover is closed, full details when open.
  $effect(() => {
    const id = ctrlKey;
    const p = pollWhileVisible((signal) => Promise.all([statusStore.load(id, !!popAnchor, isCtrl(id), signal), pins.length ? loadPins(true) : null]).then(() => true), {
      ms: 15_000,
      immediate: false,
    });
    return () => p.stop();
  });

  // ---- actions ----

  function startBuild(): void {
    if (!selected || !jobView) return;
    if (jobView.parameters.length > 0) {
      paramsError = '';
      paramsOpen = true;
    } else void confirmBuild({});
  }

  async function confirmBuild(values: Record<string, string>): Promise<void> {
    const targetCtrl = ctrl;
    const full = selected;
    if (!full || !jobView || paramsBusy) return;
    const secret = new Set(jobView.parameters.filter((p) => p.kind === 'password').map((p) => p.name));
    const what = Object.entries(values)
      .map(([k, v]) => `${k} = ${secret.has(k) ? '••• (set)' : v}`)
      .join('\n');
    paramsBusy = true;
    paramsError = '';
    try {
      const ok = await confirmProd({
        env: targetCtrl.environment,
        where: `${jobLabel(full)} on ${targetCtrl.name}`,
        verb: 'Build',
        what: what || 'No parameters (the job’s defaults).',
        typed: isProdEnv(targetCtrl.environment) ? jobLabel(full) : undefined,
      });
      if (!ok || !mounted || ctrl.id !== targetCtrl.id) return;
      const r = await jenkinsApi.startBuild(targetCtrl.id, full, values, full);
      if (!mounted) return;
      if (ctrl.id === targetCtrl.id) paramsOpen = false;
      toasts.success('Build queued', `${full} on ${targetCtrl.name}`);
      if (ctrl.id !== targetCtrl.id) return;
      void statusStore.load(targetCtrl.id, !!popAnchor, isCtrl(targetCtrl.id));
      if (r.queue_id !== undefined) follow(full, r.queue_id, targetCtrl.id);
    } catch (e) {
      if (mounted && ctrl.id === targetCtrl.id && paramsOpen) paramsError = loadErrorText(e);
      else toastError(`Couldn’t start ${full}`, e);
    } finally {
      paramsBusy = false;
    }
  }

  function follow(full: string, item: number, controllerId: string): void {
    stopQueueFollow(false);
    queuePoller = startQueueFollow(controllerId, item, {
      isActive: () => mounted && ctrl.id === controllerId && selected === full,
      onUpdate: (state, first) => {
        if (first) announce(`${full} is queued`);
        queued = { controllerId, job: full, queueId: item, state, timedOut: false };
      },
      onBuild: async (buildNumber) => {
        queued = null;
        await loadJobBuilds();
        if (!mounted || ctrl.id !== controllerId || selected !== full) return;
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

  function correlateNewBuild(opts: {
    controllerId: string;
    controllerName: string;
    controllerUrl: string;
    job: string;
    sourceNumber: number;
    minNumber: number;
    kind: 'rebuild' | 'replay';
  }): void {
    stopCorrelate();
    correlatePoller = startBuildCorrelate({
      ...opts,
      isActive: () => mounted && ctrl.id === opts.controllerId && selected === opts.job,
      onBuild: async (buildNumber) => {
        await loadJobBuilds();
        if (mounted && ctrl.id === opts.controllerId && selected === opts.job) {
          await openBuild(buildNumber, false);
        }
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
      targetCtrl,
      full,
      number: n,
      stillTarget: isBuild(targetCtrl.id, full, n),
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
      targetCtrl,
      full,
      number: n,
      latestBuild: () => Math.max(n, jobView?.builds[0]?.number ?? n),
      stillTarget: () => mounted && ctrl.id === targetCtrl.id && selected === full,
      onQueued: (queueId, before) => {
        void statusStore.load(targetCtrl.id, !!popAnchor, isCtrl(targetCtrl.id));
        if (queueId !== undefined) follow(full, queueId, targetCtrl.id);
        else {
          correlateNewBuild({
            controllerId: targetCtrl.id,
            controllerName: targetCtrl.name,
            controllerUrl: targetCtrl.url,
            job: full,
            sourceNumber: n,
            minNumber: before + 1,
            kind: 'rebuild',
          });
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
      stillController: isCtrl(targetCtrl.id),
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
    handedOff = true;
    phoneOpen = true;
    await selectJob(req.job, req.number);
    if (!mounted || ctrl.id !== req.controller) return;
    if (req.number === undefined && req.queue_id !== undefined) {
      follow(req.job, req.queue_id, req.controller);
    } else if (req.number === undefined && req.replay_base !== undefined) {
      correlateNewBuild({
        controllerId: req.controller,
        controllerName: ctrl.name,
        controllerUrl: ctrl.url,
        job: req.job,
        sourceNumber: req.replay_base,
        minNumber: req.next_build_number ?? req.replay_base + 1,
        kind: 'replay',
      });
    } else if (req.number === undefined) {
      replayedUnseen(req.job, ctrl.name, ctrl.url);
    }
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
    } else if (r.queue_id !== undefined) {
      follow(full, r.queue_id, targetCtrl.id);
    } else if (r.replay_base !== undefined) {
      correlateNewBuild({
        controllerId: targetCtrl.id,
        controllerName: targetCtrl.name,
        controllerUrl: targetCtrl.url,
        job: full,
        sourceNumber: r.replay_base,
        minNumber: r.next_build_number ?? r.replay_base + 1,
        kind: 'replay',
      });
    } else {
      replayedUnseen(full, targetCtrl.name, targetCtrl.url);
    }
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
    const items: MenuItem[] = [];
    if (selected && buildStore.view && mayBuild) {
      if (buildStore.view.detail.building) items.push({ label: `Abort #${buildStore.view.detail.number}…`, icon: 'stop', danger: true, action: () => void abort() });
      if (job?.kind === 'pipeline') items.push({ label: `Rebuild #${buildStore.view.detail.number}…`, icon: 'refresh', action: () => void rebuild() });
      if (job?.kind === 'pipeline') items.push({ label: `Replay #${buildStore.view.detail.number}…`, icon: 'play', action: () => (replayOpen = true) });
    }
    if (multibranch && canEdit) items.push({ label: 'Scan repository now…', icon: 'refresh', action: () => void scan(multibranch) });
    if (selected) {
      const url = buildStore.number !== null ? `${jobUrl(selected)}${buildStore.number}/` : jobUrl(selected);
      if (items.length) items.push({ separator: true });
      items.push({ label: 'Open in Jenkins', icon: 'external', action: () => void openExternal(url) });
      items.push({ label: 'Copy link', icon: 'link', action: () => void copyWithToast(url, 'Link') });
    }
    if (items.length) items.push({ separator: true });
    if (viewport.navDrawer && controllers.length > 1) {
      items.push({
        label: 'Connection',
        icon: 'pipeline',
        hint: ctrl.name,
        children: controllers.map((c) => ({ label: c.name, checked: c.id === ctrl.id, action: () => onselect(c.id) })),
      });
    }
    items.push({ label: 'Connections…', icon: 'pipeline', action: onmanage });
    return items;
  }

  function rowMenu(j: JenkinsJobExt): MenuItem[] {
    const items: MenuItem[] = [];
    if (!isContainer(j)) {
      const on = pinnedHere.has(j.full_name);
      items.push({ label: on ? 'Unpin' : 'Pin', icon: 'pin', action: () => void togglePin(j.full_name, !on) });
    }
    if (j.kind === 'multibranch' && canEdit) items.push({ label: 'Scan repository now…', icon: 'refresh', action: () => void scan(j.full_name) });
    items.push({ label: 'Open in Jenkins', icon: 'external', action: () => void openExternal(jobUrl(j.full_name)) });
    items.push({ label: 'Copy link', icon: 'link', action: () => void copyWithToast(jobUrl(j.full_name), 'Link') });
    return items;
  }

  function entryMenu(en: GroupEntry): MenuItem[] {
    if (en.controller) return [{ label: `Open on ${en.where}`, icon: 'external', action: () => openEntry(en) }];
    const on = pinnedHere.has(en.job);
    return [
      { label: on ? 'Unpin' : 'Pin', icon: 'pin', action: () => void togglePin(en.job, !on) },
      { label: 'Open in Jenkins', icon: 'external', action: () => void openExternal(jobUrl(en.job)) },
    ];
  }

  function paneMenu(): MenuItem[] {
    return [
      { label: 'Find builds…', icon: 'search', action: () => (findQuery = filter.trim()) },
      { label: 'Refresh', icon: 'refresh', action: () => void loadTree() },
      { separator: true },
      {
        label: 'Open on the latest failed or running build',
        checked: landing === 'hot',
        action: () => {
          landing = landing === 'hot' ? 'place' : 'hot';
          setJenkinsLanding(landing);
        },
      },
    ];
  }

  function filterKeys(e: KeyboardEvent): void {
    // Tab with text in the filter: find builds by that text (DESIGN §3).
    if (e.key === 'Tab' && !e.shiftKey && filter.trim()) {
      e.preventDefault();
      findQuery = filter.trim();
    }
  }
</script>

<div class="jk" class:prod data-testid="jenkins-console">
  <PageHeader title="CI/CD" icon="pipeline" class="jk-topbar" {more}>
    {#snippet badge()}
      {#if !viewport.navDrawer}{@render switcher?.()}{/if}
      <EnvBadge env={ctrl.environment} />
    {/snippet}
    {#snippet actions()}
      {#if mayBuild && job && !isContainer(job)}
        <button type="button" class="btn primary" onclick={startBuild} data-testid="jk-build-btn">{jobView?.parameters.length ? 'Build…' : 'Build'}</button>
      {/if}
    {/snippet}
  </PageHeader>

  <PageBody fill padded={false}>
    {#if treeStore.loading || (treeStore.error && treeStore.tree.length === 0)}
      <LoadState variant="page" empty what="the jobs on {ctrl.name}" loading={treeStore.loading} error={treeStore.error} onretry={() => void loadTree(true)} />
    {:else}
      <ListDetail module="ci" legacy={{ w: 'otto.pane.jenkins.list.w' }} name="Jobs" open={phoneOpen} onback={() => (phoneOpen = false)} empty={treeStore.tree.length === 0} title={selected ? jobLabel(selected) : undefined}>
        {#snippet list()}
          <ListPane menu={paneMenu} testid="jk-jobs">
            {#snippet searchRow()}<input
                class="input"
                dir="auto"
                aria-label="Filter jobs (Tab: find builds)"
                placeholder="Filter jobs, Tab finds builds…"
                bind:value={filter}
                oninput={(e) => setJenkinsViewState(ctrl.id, { filter: e.currentTarget.value })}
                onkeydown={filterKeys}
                data-testid="jk-filter"
              />{/snippet}
            <JenkinsJobTree
              tree={treeStore.tree}
              open={treeStore.open}
              {filter}
              {selected}
              treeError={treeStore.error}
              folderLoading={treeStore.folderLoading}
              folderErrors={treeStore.folderErrors}
              rootNextOffset={treeStore.rootNextOffset}
              rootLoadingMore={treeStore.rootLoadingMore}
              rootMoreError={treeStore.rootMoreError}
              onexpand={(j) => {
                void treeStore.expand(ctrl.id, j, isCtrl(ctrl.id));
                setJenkinsViewState(ctrl.id, { open: [...treeStore.open] });
              }}
              onselect={(j) => {
                phoneOpen = true;
                if (j.full_name !== selected) void selectJob(j.full_name);
              }}
              onretryfolder={(j) => void treeStore.loadFolder(ctrl.id, j, isCtrl(ctrl.id))}
              onloadmorefolder={(j) => void treeStore.loadMoreFolder(ctrl.id, j, isCtrl(ctrl.id))}
              onloadmoreroot={() => void treeStore.loadMoreRoot(ctrl.id, isCtrl(ctrl.id))}
              onretrytree={() => void loadTree(false)}
              onclearfilter={() => (filter = '')}
              rowmenu={rowMenu}
              groups={groupData}
              collapsed={collapsedSet}
              ontogglegroup={toggleGroup}
              pinned={pinnedHere}
              onpin={(full, on) => void togglePin(full, on)}
              onopenentry={openEntry}
              entrymenu={entryMenu}
              {allCount}
              scroll={listScroll}
              onscroll={(top) => setJenkinsViewState(ctrl.id, { listScroll: top })}
            />
            {#snippet footer()}
              <button
                type="button"
                class="strip"
                aria-haspopup="dialog"
                onclick={(e) => {
                  popAnchor = e.currentTarget;
                  void statusStore.load(ctrl.id, true, isCtrl(ctrl.id));
                }}
                disabled={!statusStore.status && !statusStore.error}
                data-testid="jk-strip"
              >
                {#if statusStore.status}
                  Queue {statusStore.queueCount} · Agents {statusStore.agentsOnline}/{statusStore.agentsTotal} online{#if statusStore.error} · stale{/if}
                {:else}
                  Queue and agents unavailable
                {/if}
              </button>
            {/snippet}
          </ListPane>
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
            <!-- SLOT (builder jinput): pass `banner` (a snippet rendering its approval banner for this build) to BuildPage. -->
            <BuildPage
              controller={ctrl.id}
              job={selected}
              builds={jobView?.builds ?? []}
              recent={historyStore.recent?.rows ?? []}
              facts={historyStore.facts(buildStore.view.detail.number)}
              view={buildStore.view}
              stage={buildStore.stage}
              tab={buildTab}
              ontab={(t) => {
                buildTab = t;
                setJenkinsViewState(ctrl.id, { tab: t });
                if (selected && buildStore.number !== null) {
                  buildStore.ensureTabData(t, ctrl.id, selected, isBuild(ctrl.id, selected, buildStore.number));
                }
              }}
              onstage={(s) => {
                buildStore.stage = s;
                setJenkinsViewState(ctrl.id, { job: selected, number: buildStore.number, stageId: s?.id ?? null });
              }}
              onpick={(n) => void openBuild(n)}
              refresh={buildStore.refresh}
              buildUrl="{jobUrl(selected)}{buildStore.view.detail.number}/"
              ondiagnose={() => (diagnoseFor = { job: selected!, number: buildStore.view!.detail.number })}
              onretrystages={() => {
                if (selected && buildStore.number !== null) {
                  void buildStore.retryStages(ctrl.id, selected, buildStore.number, isBuild(ctrl.id, selected, buildStore.number));
                }
              }}
              stagesRetrying={buildStore.stagesRetrying}
              onretrytests={() => {
                if (selected && buildStore.number !== null) {
                  void buildStore.loadTestsPage(ctrl.id, selected, buildStore.number, 0, false, isBuild(ctrl.id, selected, buildStore.number));
                }
              }}
              testsLoading={buildStore.testsLoading}
              onmoretests={() => {
                const next = buildStore.view?.tests?.next_suite_offset;
                if (next !== undefined && selected && buildStore.number !== null) {
                  void buildStore.loadTestsPage(ctrl.id, selected, buildStore.number, next, true, isBuild(ctrl.id, selected, buildStore.number));
                }
              }}
              testsLoadingMore={buildStore.testsLoadingMore}
              extrasLoading={buildStore.extrasLoading}
              extrasError={buildStore.extrasError}
              onretryextras={() => {
                if (selected && buildStore.number !== null) {
                  void buildStore.loadExtras(ctrl.id, selected, buildStore.number, isBuild(ctrl.id, selected, buildStore.number));
                }
              }}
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
      if (hit.controller_id !== ctrl.id) jenkinsOpen.open({ controller: hit.controller_id, job: hit.job, number: hit.number });
      else {
        phoneOpen = true;
        void selectJob(hit.job, hit.number);
      }
    }}
    onclose={() => (findQuery = null)}
  />
{/if}
{#if paramsOpen && selected && jobView}
  <ParamsModal job={selected} params={jobView.parameters} busy={paramsBusy} error={paramsError} onsubmit={(v) => void confirmBuild(v)} onclose={() => { paramsOpen = false; paramsError = ''; }} />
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
  .strip { width: 100%; border: 0; background: transparent; color: var(--text-dim); font-size: var(--fs-xs); text-align: start; padding: 4px 16px; cursor: pointer; }
  .strip:hover:not(:disabled) { color: var(--text); }
  .inline-banner { padding: 4px 16px; border-bottom: 1px solid var(--separator); }
  .queued { display: flex; align-items: center; gap: 6px; margin: 0; padding: 8px 16px; font-size: var(--fs-s); color: var(--text-dim); border-bottom: 1px solid var(--separator); }
</style>
