<script lang="ts">
  // The Jenkins console (design jenkins-devops.md §3 "Jenkins page", layer 4),
  // the CI page's Jenkins provider (../providers.ts; the page shell CiPage
  // owns which controller is selected and its switcher): the job tree in the shared list pane with the
  // "Queue n · Agents x/y online" strip, and the build page. Opens on the
  // most recent failed or running build of the controller. Build / Abort /
  // Rebuild confirm first (decision 8; a prod controller asks for the typed
  // job name) and appear only when the Otto user has CI: Edit AND the
  // controller's Jenkins user may build the job.
  import { untrack, type Snippet } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import PageHeader from '../../../lib/components/PageHeader.svelte';
  import PageBody from '../../../lib/components/PageBody.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import EnvBadge from '../../../lib/components/EnvBadge.svelte';
  import Icon, { type IconName } from '../../../lib/components/Icon.svelte';
  import ListDetail from '../../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../../lib/components/side/ListPane.svelte';
  import SideRow from '../../../lib/components/side/SideRow.svelte';
  import type { GlyphStatus } from '../../../lib/components/StatusGlyph.svelte';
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
  import { pollWhileVisible } from '../../../lib/poll';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { rel } from '../../../lib/stores/now.svelte';
  import { jenkinsApi } from '../../../lib/api/jenkins';
  import type { JenkinsBuildView, JenkinsController, JenkinsJob, JenkinsJobView, JenkinsQueueState, JenkinsStage, JenkinsStatus } from '../../../lib/api/types';
  import BuildPage from './BuildPage.svelte';
  import ParamsModal from './ParamsModal.svelte';
  import QueuePopover from './QueuePopover.svelte';
  import { buildStatus, findJob, isContainer, jobLabel, keepLoaded, landingStage, openingJob, parentOf, visibleRows } from './jenkinsModel';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { jenkinsOpen, type JenkinsOpenRequest } from '../../../lib/jenkins/jenkinsOpen.svelte';
  import { getJenkinsViewState, setJenkinsViewState, type JenkinsBuildTab } from './jenkinsViewState';

  // Replay (design §4 layer 3) and Diagnose (layer 4) load as their own chunks.
  const Replay = lazyComponent(() => import('../../../lib/jenkins/ReplayModal.svelte'));
  const Diagnose = lazyComponent(() => import('./JenkinsDiagnoseAside.svelte'));

  interface Props {
    /** The CI page's Jenkins connections (providers.ts list). */
    connections: JenkinsController[];
    /** The selected controller's id (the page shell keeps it). */
    selected: string;
    onselect: (id: string) => void;
    onmanage: () => void;
    /** The page's connection switcher, shown in this header (not on a phone). */
    switcher?: Snippet;
  }
  let { connections: controllers, selected: ctrlId, onselect, onmanage, switcher }: Props = $props();

  const hidden = () => document.visibilityState === 'hidden';
  const ctrl = $derived(controllers.find((c) => c.id === ctrlId) ?? controllers[0]);
  /** The controller's id alone: a reload of the list (a save in the
   *  Controllers dialog) gives `ctrl` a new object, which must not start over. */
  const ctrlKey = $derived(ctrl.id);
  const prod = $derived(isProdEnv(ctrl.environment));
  const canEdit = $derived(auth.can('ci', 'edit'));

  let tree = $state<JenkinsJob[]>([]);
  let treeLoading = $state(true);
  let treeError = $state('');
  const open = new SvelteSet<string>();
  let filter = $state('');
  let selected = $state<string | null>(null);
  let jobView = $state<JenkinsJobView | null>(null);
  let jobError = $state('');
  let number = $state<number | null>(null);
  let view = $state<JenkinsBuildView | null>(null);
  let viewError = $state('');
  let stage = $state<JenkinsStage | null>(null);
  let buildTab = $state<JenkinsBuildTab>('log');
  let pendingStageId: string | null | undefined = undefined;
  let refresh = $state(0);
  let status = $state<JenkinsStatus | null>(null);
  let statusError = $state('');
  let queued = $state<JenkinsQueueState | null>(null);
  let phoneOpen = $state(false);
  let paramsOpen = $state(false);
  let paramsBusy = $state(false);
  let paramsError = $state('');
  let popAnchor = $state<HTMLElement | null>(null);
  const folderLoading = new SvelteSet<string>();
  let folderErrors = $state<Record<string, string>>({});
  let seq = 0;
  let replayOpen = $state(false);
  let diagnoseFor = $state<{ job: string; number: number } | null>(null);
  /** Another module opened a build here (jenkinsOpen): no landing over it. */
  let handedOff = false;
  /** Refreshes of the running build that failed in a row (the last view stays; polling backs off). */
  let missed = $state(0);
  let missedError = $state('');

  const job = $derived(selected ? findJob(tree, selected) : null);
  const mayBuild = $derived(canEdit && !!jobView?.can_build);
  const rows = $derived(visibleRows(tree, open, filter));

  /** `https://ci/job/team/job/app/` for a job's full name. */
  function jobUrl(full: string): string {
    return ctrl.url + full.split('/').map((s) => `job/${encodeURIComponent(s)}/`).join('');
  }

  // A controller switch restores that controller's remembered view (or lands fresh).
  $effect(() => {
    const id = ctrlKey;
    untrack(() => {
      seq++;
      const saved = getJenkinsViewState(id);
      tree = []; selected = null; jobView = null; jobError = '';
      number = null; view = null; viewError = ''; stage = null;
      buildTab = saved?.tab ?? 'log'; pendingStageId = saved?.stageId;
      queued = null; status = null; statusError = ''; missed = 0; missedError = '';
      folderLoading.clear(); folderErrors = {};
      paramsOpen = false; paramsBusy = false; paramsError = '';
      diagnoseFor = null; replayOpen = false;
      handedOff = jenkinsOpen.pending?.controller === id;
      open.clear();
      // A05: start an exact restored-job/build lookup in parallel with the job tree.
      if (!handedOff && saved?.job) {
        void selectJob(saved.job, saved.number ?? undefined, { restoring: true, restoreStageId: saved.stageId });
      }
      void loadTree(true);
      void loadStatus();
    });
  });

  async function loadTree(land = false): Promise<void> {
    const my = ++seq;
    const id = ctrl.id;
    treeLoading = tree.length === 0;
    try {
      const t = await jenkinsApi.jobs(id);
      if (my !== seq || ctrl.id !== id) return;
      tree = keepLoaded(t, tree);
      treeError = '';
      if (land && !handedOff) {
        if (selected) {
          // Restored job already started loading in parallel; expand its folders now.
          void loadAncestors(selected);
        } else {
          const saved = getJenkinsViewState(id);
          if (saved?.job) {
            void selectJob(saved.job, saved.number ?? findJob(t, saved.job)?.last_build?.number, {
              restoring: true,
              restoreStageId: saved.stageId,
            });
          } else {
            const full = openingJob(t, recallSelection(`jenkins.job.${id}`));
            if (full) void selectJob(full, findJob(t, full)?.last_build?.number);
          }
        }
      }
    } catch (e) {
      if (my === seq && ctrl.id === id) treeError = loadErrorText(e);
    } finally {
      if (my === seq && ctrl.id === id) treeLoading = false;
    }
  }

  async function loadFolder(j: JenkinsJob): Promise<void> {
    if (folderLoading.has(j.full_name)) return;
    const id = ctrl.id;
    folderLoading.add(j.full_name);
    if (folderErrors[j.full_name]) {
      const next = { ...folderErrors };
      delete next[j.full_name];
      folderErrors = next;
    }
    try {
      const children = await jenkinsApi.jobs(id, j.full_name, 2);
      if (ctrl.id !== id) return;
      j.children = children;
      tree = [...tree];
    } catch (e) {
      if (ctrl.id === id) {
        folderErrors = { ...folderErrors, [j.full_name]: loadErrorText(e) };
      }
    } finally {
      folderLoading.delete(j.full_name);
    }
  }

  async function expand(j: JenkinsJob): Promise<void> {
    if (open.has(j.full_name)) {
      open.delete(j.full_name);
      return;
    }
    open.add(j.full_name);
    if (j.children) return;
    await loadFolder(j);
  }

  /** A job deeper than the tree read (a hand-off): load its folders from the top. */
  async function loadAncestors(full: string): Promise<void> {
    const id = ctrl.id;
    const parts = full.split('/');
    for (let i = 1; i < parts.length; i++) {
      if (ctrl.id !== id) return;
      const node = findJob(tree, parts.slice(0, i).join('/'));
      if (!node || node.children) continue;
      try {
        const children = await jenkinsApi.jobs(id, node.full_name, 2);
        if (ctrl.id !== id) return;
        node.children = children;
        tree = [...tree];
      } catch {
        return; // the row stays out of the tree; the build page still opens
      }
    }
  }

  async function selectJob(
    full: string,
    pick?: number,
    opts?: { restoring?: boolean; restoreStageId?: string | null | undefined },
  ): Promise<void> {
    const id = ctrl.id;
    selected = full;
    rememberSelection(`jenkins.job.${id}`, full);
    if (opts?.restoring) {
      pendingStageId = opts.restoreStageId;
    } else {
      pendingStageId = undefined;
      setJenkinsViewState(id, { job: full, number: pick ?? null, stageId: undefined });
    }
    for (let p = parentOf(full); p; p = parentOf(p)) open.add(p);
    void loadAncestors(full);
    jobView = null;
    jobError = '';
    view = null;
    viewError = '';
    missed = 0;
    if (pick !== undefined) {
      // A05: when the build number is already known (restored view, tree click,
      // handoff), fetch the build in parallel with the job summary.
      await Promise.all([loadJob(pick, opts?.restoring, true), openBuild(pick, true, opts?.restoring)]);
      return;
    }
    await loadJob(undefined, opts?.restoring, false);
  }

  async function loadJob(pick?: number, restoring = false, buildPrestarted = false): Promise<void> {
    const id = ctrl.id;
    const full = selected;
    if (!full) return;
    try {
      const v = await jenkinsApi.job(id, full);
      // UX #79: validate controllerId alongside job name on late responses.
      if (ctrl.id !== id || selected !== full) return;
      jobView = v;
      jobError = '';
      const n = pick ?? v.builds[0]?.number ?? null;
      if (!buildPrestarted && (n !== number || !view)) void openBuild(n, true, restoring);
    } catch (e) {
      if (ctrl.id === id && selected === full) jobError = loadErrorText(e);
    }
  }

  async function openBuild(n: number | null, land = true, restoring = false): Promise<void> {
    number = n;
    view = null;
    viewError = '';
    missed = 0;
    stage = null;
    if (!restoring) {
      pendingStageId = undefined;
      setJenkinsViewState(ctrl.id, { job: selected, number: n, stageId: undefined });
    }
    if (n === null || !selected) return;
    await loadBuild(land);
  }

  async function loadBuild(land = false): Promise<void> {
    const id = ctrl.id;
    const full = selected;
    const n = number;
    if (!full || n === null) return;
    try {
      const v = await jenkinsApi.build(id, full, n);
      // UX #79: validate controllerId as well as jobName and buildNumber.
      if (ctrl.id !== id || selected !== full || number !== n) return;
      const finished = view?.detail.building && !v.detail.building;
      view = v;
      viewError = '';
      missed = 0;
      setJenkinsViewState(id, { job: full, number: v.detail.number });
      if (pendingStageId !== undefined) {
        const targetStageId = pendingStageId;
        pendingStageId = undefined;
        if (targetStageId === null) {
          stage = null;
        } else {
          stage =
            findStage(v.stages.stages, targetStageId) ??
            (land && !v.detail.building && v.stages.source === 'graph_view'
              ? landingStage(v.stages.stages)
              : null);
        }
      } else if ((land || (finished && !stage)) && !v.detail.building && v.stages.source === 'graph_view') {
        // A failed build lands on its failing stage (also when it just failed
        // while watched, unless a stage was picked).
        stage = landingStage(v.stages.stages);
      } else if (stage) {
        stage = findStage(v.stages.stages, stage.id) ?? stage;
      }
      refresh++;
      if (finished) {
        void loadJobBuilds();
        void loadTree();
      }
    } catch (e) {
      if (ctrl.id !== id || selected !== full || number !== n) return;
      // A refresh that fails keeps the last view and tries again, slower.
      if (view) {
        missedError = loadErrorText(e);
        missed++;
      } else viewError = loadErrorText(e);
    }
  }

  function findStage(list: JenkinsStage[], id: string): JenkinsStage | null {
    for (const s of list) {
      if (s.id === id) return s;
      const c = findStage(s.children, id);
      if (c) return c;
    }
    return null;
  }

  async function loadJobBuilds(): Promise<void> {
    const id = ctrl.id;
    const full = selected;
    if (!full) return;
    try {
      const v = await jenkinsApi.job(id, full);
      if (ctrl.id === id && selected === full) jobView = v;
    } catch {
      /* the list keeps its last good load */
    }
  }

  // While the open build runs: re-read its header and stages (3 s visible,
  // 5 s hidden); the log has its own poller (buildFeed).
  // A failed refresh waits 6, 12, 24, then 30 s.
  $effect(() => {
    if (!view?.detail.building) return;
    const ms = Math.min(30_000, (hidden() ? 5000 : 3000) * 2 ** missed);
    const t = setTimeout(() => void loadBuild(), ms);
    return () => clearTimeout(t);
  });

  async function loadStatus(): Promise<void> {
    const id = ctrl.id;
    try {
      const s = await jenkinsApi.status(id);
      if (ctrl.id === id) {
        status = s;
        statusError = '';
      }
    } catch (e) {
      // Codex UX #113: keep the last good status + QueuePopover mounted on outage.
      if (ctrl.id === id) statusError = loadErrorText(e);
    }
  }
  // The strip refreshes every 15 s while the page is visible.
  $effect(() => {
    void ctrlKey;
    const p = pollWhileVisible(() => loadStatus(), { ms: 15_000, immediate: false });
    return () => p.stop();
  });

  // ---- actions ----

  function where(full: string, n?: number): string {
    return `${jobLabel(full)}${n ? ` #${n}` : ''} on ${ctrl.name}`;
  }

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
      const ok = await confirmProd({ env: targetCtrl.environment, where: `${jobLabel(full)} on ${targetCtrl.name}`, verb: 'Build', what: what || 'No parameters (the job’s defaults).', typed: targetCtrl.environment === 'prod' ? jobLabel(full) : undefined });
      // Cancel keeps the form and what was typed in it; switching controller mid-confirm aborts.
      if (!ok || ctrl.id !== targetCtrl.id) return;
      const r = await jenkinsApi.startBuild(targetCtrl.id, full, values, full);
      if (ctrl.id === targetCtrl.id) paramsOpen = false;
      toasts.success('Build queued', `${full} on ${targetCtrl.name}`);
      if (ctrl.id !== targetCtrl.id) return;
      void loadStatus();
      if (r.queue_id !== undefined) void follow(full, r.queue_id, targetCtrl.id);
    } catch (e) {
      // Codex UX #111: keep ParamsModal mounted with typed values & inline Retry on error.
      if (ctrl.id === targetCtrl.id && paramsOpen) paramsError = loadErrorText(e);
      else toastError(`Couldn’t start ${full}`, e);
    } finally {
      paramsBusy = false;
    }
  }

  /** Follow a triggered build's queue item until it has a number. */
  async function follow(full: string, item: number, controllerId: string): Promise<void> {
    for (;;) {
      if (ctrl.id !== controllerId || selected !== full) return;
      try {
        const q = await jenkinsApi.queueItem(controllerId, item);
        if (ctrl.id !== controllerId || selected !== full) return;
        if (q.cancelled) {
          queued = null;
          toasts.info('The queued build was canceled', full);
          return;
        }
        if (q.build_number !== undefined) {
          queued = null;
          await loadJobBuilds();
          // UX #80: re-validate controllerId and jobName after awaiting builds
          // so a mid-handoff selection switch never opens the build on the wrong job.
          if (ctrl.id !== controllerId || selected !== full) return;
          await openBuild(q.build_number, false);
          if (ctrl.id === controllerId) void loadStatus();
          return;
        }
        if (!queued) announce(`${full} is queued`);
        queued = q;
      } catch (e) {
        if (ctrl.id === controllerId && selected === full) {
          queued = null;
          toastError('Couldn’t follow the queued build', e);
        }
        return;
      }
      await new Promise((r) => setTimeout(r, hidden() ? 5000 : 1000));
    }
  }

  async function abort(): Promise<void> {
    const id = ctrl.id;
    const full = selected;
    const n = number;
    if (!full || n === null) return;
    const ok = await confirmProd({ env: ctrl.environment, where: where(full, n), verb: 'Abort', what: 'The running build stops and Jenkins marks it Aborted.', typed: prod ? jobLabel(full) : undefined, danger: true });
    if (!ok || ctrl.id !== id) return;
    try {
      await jenkinsApi.abort(id, full, n, full);
      toasts.success('Abort sent', where(full, n));
      setTimeout(() => {
        if (ctrl.id === id && selected === full && number === n) void loadBuild();
      }, 1000);
    } catch (e) {
      toastError(`Couldn’t abort ${full} #${n}`, e);
    }
  }

  function isRebuildCauseFor(causes: readonly string[], sourceNumber: number): boolean {
    const tags = [`replayed #${sourceNumber}`, `rebuilt #${sourceNumber}`, `rebuild of #${sourceNumber}`];
    return causes.some((c) => {
      const lc = c.toLowerCase();
      return tags.some((t) => lc.includes(t));
    });
  }

  async function rebuild(): Promise<void> {
    const id = ctrl.id, full = selected, n = number;
    if (!full || n === null) return;
    const ok = await confirmProd({ env: ctrl.environment, where: where(full, n), verb: 'Rebuild', what: `Run #${n} again with the same script and parameters.`, typed: prod ? jobLabel(full) : undefined });
    if (!ok || ctrl.id !== id || selected !== full) return;
    try {
      const before = jobView?.builds[0]?.number ?? 0;
      await jenkinsApi.rebuild(id, full, n, full);
      toasts.success('Rebuild queued', where(full, n));
      // UX #81: match candidate builds > `before` by their Jenkins cause instead of attaching to any concurrent build.
      const checked = new Set<number>();
      for (let i = 0; i < 20 && ctrl.id === id && selected === full; i++) {
        await new Promise((r) => setTimeout(r, 1000));
        if (ctrl.id !== id || selected !== full) return;
        await loadJobBuilds();
        if (ctrl.id !== id || selected !== full) return;
        const candidates = (jobView?.builds ?? []).map((b) => b.number).filter((bn) => bn > before && !checked.has(bn)).sort((a, b) => a - b);
        for (const bn of candidates) {
          try {
            const detail = await jenkinsApi.build(id, full, bn);
            if (ctrl.id !== id || selected !== full) return;
            if (isRebuildCauseFor(detail.detail.causes, n)) {
              await openBuild(bn, false);
              return;
            }
            if (detail.detail.causes.length > 0 || !detail.detail.building) checked.add(bn);
          } catch { /* transient read error — retry candidate on next tick */ }
        }
      }
    } catch (e) {
      toastError(`Couldn’t rebuild ${full} #${n}`, e);
    }
  }

  async function scan(mb: string): Promise<void> {
    const ok = await confirmProd({ env: ctrl.environment, where: where(mb), verb: 'Scan', title: 'Scan the repository now?', what: 'Jenkins re-reads the repository and adds or removes branch jobs.', typed: prod ? jobLabel(mb) : undefined });
    if (!ok) return;
    try {
      await jenkinsApi.startBuild(ctrl.id, mb, {}, mb);
      toasts.success('Scan started', mb);
      setTimeout(() => {
        const node = findJob(tree, mb);
        if (node) node.children = undefined;
        void loadTree();
      }, 4000);
    } catch (e) {
      toastError(`Couldn’t scan ${mb}`, e);
    }
  }

  // A build another module started (the IDE's Replay): open its job and follow it.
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
    if (ctrl.id !== req.controller) return;
    if (req.number === undefined && req.queue_id !== undefined) void follow(req.job, req.queue_id, req.controller);
    else if (req.number === undefined) replayedUnseen(req.job);
  }

  function replayStarted(full: string, r: { queue_id?: number; number?: number }): void {
    const id = ctrl.id;
    void loadStatus();
    if (r.number !== undefined || r.queue_id !== undefined) toasts.success('Replay started', where(full));
    if (r.number !== undefined) {
      void loadJobBuilds().then(() => {
        if (ctrl.id === id && selected === full) void openBuild(r.number!, false);
      });
    } else if (r.queue_id !== undefined) void follow(full, r.queue_id, id);
    else replayedUnseen(full);
  }

  /** Jenkins took the replay but Otto could not see the new build yet: say
   *  so (never an error that invites a second replay) and link the job. */
  function replayedUnseen(full: string): void {
    void loadJobBuilds();
    toasts.push('info', 'Replayed — Otto could not load the new build yet', `It appears in ${full}’s builds on ${ctrl.name} once Jenkins lists it.`, 8000, {
      action: { label: 'Open in Jenkins', run: () => void openExternal(jobUrl(full)) },
    });
  }

  const multibranch = $derived(selected && findJob(tree, parentOf(selected))?.kind === 'multibranch' ? parentOf(selected) : null);

  function more(): MenuItem[] {
    const items: MenuItem[] = [];
    if (selected && view && mayBuild) {
      if (view.detail.building) items.push({ label: `Abort #${view.detail.number}…`, icon: 'stop', danger: true, action: () => void abort() });
      if (job?.kind === 'pipeline') items.push({ label: `Rebuild #${view.detail.number}…`, icon: 'refresh', action: () => void rebuild() });
      // The dialog asks Jenkins whether its user may replay, and says why not.
      if (job?.kind === 'pipeline') items.push({ label: `Replay #${view.detail.number}…`, icon: 'play', action: () => (replayOpen = true) });
    }
    if (multibranch && canEdit) items.push({ label: 'Scan repository now…', icon: 'refresh', action: () => void scan(multibranch) });
    if (selected) {
      const url = number !== null ? `${jobUrl(selected)}${number}/` : jobUrl(selected);
      if (items.length) items.push({ separator: true });
      items.push({ label: 'Open in Jenkins', icon: 'external', action: () => void openExternal(url) });
      items.push({ label: 'Copy link', icon: 'link', action: () => void copyWithToast(url, 'Link') });
    }
    if (items.length) items.push({ separator: true });
    // A phone's one header row has no room for the switcher: it is here.
    if (viewport.navDrawer && controllers.length > 1) {
      items.push({ label: 'Connection', icon: 'pipeline', hint: ctrl.name, children: controllers.map((c) => ({ label: c.name, checked: c.id === ctrl.id, action: () => onselect(c.id) })) });
    }
    items.push({ label: 'Connections…', icon: 'pipeline', action: onmanage });
    return items;
  }

  function rowMenu(j: JenkinsJob): MenuItem[] {
    const items: MenuItem[] = [];
    if (j.kind === 'multibranch' && canEdit) items.push({ label: 'Scan repository now…', icon: 'refresh', action: () => void scan(j.full_name) });
    items.push({ label: 'Open in Jenkins', icon: 'external', action: () => void openExternal(jobUrl(j.full_name)) });
    items.push({ label: 'Copy link', icon: 'link', action: () => void copyWithToast(jobUrl(j.full_name), 'Link') });
    return items;
  }

  /** A job's last build as the row's leading glyph; the meta line says it in words. */
  const GLYPH: Record<string, GlyphStatus> = { running: 'running', succeeded: 'success', failed: 'failed', unstable: 'needs', aborted: 'idle', not_built: 'idle', none: 'idle' };
  const ICONS: Record<string, IconName> = { folder: 'folder', multibranch: 'branch', org_folder: 'folder', pipeline: 'pipeline', freestyle: 'box', other: 'file' };
  const online = $derived(status ? status.agents.agents.filter((a) => !a.offline).length : 0);
</script>

<div class="jk" class:prod data-testid="jenkins-console">
  <PageHeader title="CI" icon="pipeline" class="jk-topbar" {more}>
    {#snippet badge()}
      <!-- A phone: the switcher is under ⋯, the title keeps the room. -->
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
    {#if treeLoading || (treeError && tree.length === 0)}
      <LoadState variant="page" empty what="the jobs on {ctrl.name}" loading={treeLoading} error={treeError} onretry={() => void loadTree(true)} />
    {:else}
      <ListDetail module="ci" legacy={{ w: 'otto.pane.jenkins.list.w' }} name="Jobs" open={phoneOpen} onback={() => (phoneOpen = false)} empty={tree.length === 0} title={selected ? jobLabel(selected) : undefined}>
        {#snippet list()}
          <ListPane menu={() => [{ label: 'Refresh', icon: 'refresh', action: () => void loadTree() }]} testid="jk-jobs">
            {#snippet searchRow()}<input class="input" dir="auto" aria-label="Filter jobs" placeholder="Filter jobs…" bind:value={filter} />{/snippet}
            <div role="tree" aria-label="Jobs">
              {#each rows as r (r.job.full_name)}
                {@const j = r.job}
                <SideRow
                  tree
                  icon={ICONS[j.kind] ?? 'file'}
                  status={j.last_build && !isContainer(j) ? GLYPH[buildStatus(j.last_build).key] : undefined}
                  meta={j.last_build && !isContainer(j) ? `#${j.last_build.number} · ${buildStatus(j.last_build).label}` : undefined}
                  title={jobLabel(j.name)}
                  depth={r.depth}
                  expanded={isContainer(j) ? open.has(j.full_name) || !!filter.trim() : undefined}
                  ontoggle={() => void expand(j)}
                  selected={j.full_name === selected}
                  menu={() => rowMenu(j)}
                  testid="jk-job-{j.full_name}"
                  onclick={() => {
                    if (isContainer(j)) void expand(j);
                    else {
                      phoneOpen = true;
                      if (j.full_name !== selected) void selectJob(j.full_name);
                    }
                  }}
                >
                  {#snippet trailing()}{#if j.last_build && !isContainer(j)}{rel(j.last_build.timestamp, { compact: true })}{/if}{/snippet}
                </SideRow>
                {#if isContainer(j) && open.has(j.full_name) && !j.children}
                  {#if folderLoading.has(j.full_name)}
                    <div class="folder-state" style="padding-inline-start: {(r.depth + 2) * 14 + 12}px">
                      <LoadState variant="compact" what="folder" loading empty rows={2} />
                    </div>
                  {:else if folderErrors[j.full_name]}
                    <div class="folder-state err" style="padding-inline-start: {(r.depth + 2) * 14 + 12}px">
                      <LoadState variant="compact" what="folder" error={folderErrors[j.full_name]} onretry={() => void loadFolder(j)} empty={false} />
                    </div>
                  {/if}
                {/if}
              {:else}
                <p class="none">No jobs match “{filter}”. <button type="button" class="btn link small" onclick={() => (filter = '')}>Clear</button></p>
              {/each}
            </div>
            {#snippet footer()}
              <button type="button" class="strip" aria-haspopup="dialog" onclick={(e) => { popAnchor = e.currentTarget; void loadStatus(); }} disabled={!status && !statusError} data-testid="jk-strip">
                {#if status}
                  Queue {status.queue.length} · Agents {online}/{status.agents.agents.length} online{#if statusError} · stale{/if}
                {:else}
                  Queue and agents unavailable
                {/if}
              </button>
            {/snippet}
          </ListPane>
        {/snippet}

        {#if tree.length === 0}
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
        {:else if jobError}
          <LoadState variant="page" empty what={selected} error={jobError} onretry={() => void loadJob()} />
        {:else if !jobView}
          <LoadState variant="page" empty what={selected} loading />
        {:else}
          {#if missed > 0 && view}
            <p class="queued" title={missedError} use:announceShown={{ text: `Reconnecting to ${ctrl.name}` }} data-testid="jk-reconnecting"><span class="spinner" style:--spinner-size="12px" aria-hidden="true"></span> Reconnecting to {ctrl.name}… The build below is as of the last answer.</p>
          {/if}
          {#if queued}
            <p class="queued" data-testid="jk-queued"><Icon name="clock" size={13} /> Queued: {queued.why ?? 'waiting for an executor'}</p>
          {/if}
          {#if jobView.builds.length === 0 && number === null}
            {#if !queued}
              <EmptyState
                variant="page"
                icon="pipeline"
                title="No builds of {selected} yet"
                body={mayBuild ? 'Build it to see its stages and log here.' : 'Nothing has run here yet.'}
                actionLabel={mayBuild ? 'Build' : undefined}
                onaction={mayBuild ? startBuild : undefined}
              />
            {/if}
          {:else if viewError}
            <LoadState variant="page" empty what="build #{number}" error={viewError} onretry={() => void loadBuild(true)} />
          {:else if !view}
            <LoadState variant="page" empty what="build #{number}" loading />
          {:else}
            <BuildPage
              controller={ctrl.id}
              job={selected}
              builds={jobView.builds}
              {view}
              {stage}
              tab={buildTab}
              ontab={(t) => {
                buildTab = t;
                setJenkinsViewState(ctrl.id, { tab: t });
              }}
              onstage={(s) => {
                stage = s;
                setJenkinsViewState(ctrl.id, { job: selected, number, stageId: s?.id ?? null });
              }}
              onpick={(n) => void openBuild(n)}
              {refresh}
              buildUrl="{jobUrl(selected)}{view.detail.number}/"
              ondiagnose={() => (diagnoseFor = { job: selected!, number: view!.detail.number })}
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

{#if paramsOpen && selected && jobView}
  <ParamsModal job={selected} params={jobView.parameters} busy={paramsBusy} error={paramsError} onsubmit={(v) => void confirmBuild(v)} onclose={() => { paramsOpen = false; paramsError = ''; }} />
{/if}
{#if replayOpen && selected && number !== null && Replay.component}
  <Replay.component controller={ctrl} script={null} job={selected} {number} onclose={() => (replayOpen = false)} onstarted={replayStarted} />
{/if}
{#if popAnchor && (status || statusError)}
  <QueuePopover {status} error={statusError} onretry={() => void loadStatus()} anchor={popAnchor} onclose={() => (popAnchor = null)} />
{/if}

<style>
  .jk { display: flex; flex-direction: column; height: 100%; min-height: 0; }
  .jk.prod :global(.jk-topbar) { box-shadow: inset 0 2px 0 color-mix(in srgb, var(--danger) 60%, transparent); }
  .strip { width: 100%; border: 0; background: transparent; color: var(--text-dim); font-size: var(--fs-xs); text-align: start; padding: 4px 16px; cursor: pointer; }
  .strip:hover:not(:disabled) { color: var(--text); }
  .none { margin: 0; padding: 8px 16px; font-size: var(--fs-s); color: var(--text-dim); }
  .folder-state { display: flex; align-items: center; gap: 6px; padding-block: 4px; padding-inline-end: 12px; font-size: var(--fs-xs); color: var(--text-dim); }
  .folder-state.err { color: var(--danger); }
  .queued { display: flex; align-items: center; gap: 6px; margin: 0; padding: 8px 16px; font-size: var(--fs-s); color: var(--text-dim); border-bottom: 1px solid var(--separator); }
</style>
