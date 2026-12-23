// Reactive state & actions controller for the Containers module.
// Keeps `ContainersPage.svelte` focused on layout/chrome (<400 LOC).

import { containersApi } from '../../lib/api/containers';
import { ApiError, isAbortError, postNdjsonStream } from '../../lib/api/client';
import { confirmer } from '../../lib/confirm.svelte';
import { toasts } from '../../lib/toast.svelte';
import { toastError } from '../../lib/toastError';
import { loadErrorText } from '../../lib/loadError';
import { formatBytes } from '../../lib/metric-format';
import { plural } from '../../lib/plural';
import { recallSelection, rememberSelection } from '../../lib/lastSelection';
import type {
  ContainerSummary,
  ContainersStatusResp,
  DockerContextInfo,
  ImageSummary,
  NetworkSummary,
  RuntimeStatusResp,
  VolumeSummary,
} from '../../lib/api/types/containers';
import {
  applyPullStreamEvent,
  computeStackStats,
  stackMemberSummary,
  containerActionConfirm,
  engineKindLabel,
  pickInitialContainer,
  runtimeActionConfirm,
  stackActionConfirm,
  type ContainerDetailTab,
  type ContainersMainTab,
  type ImagePullJob,
  type PullStreamEvent,
} from './containers-util';

export type ContainerLifecycleAction = 'start' | 'stop' | 'restart' | 'pause' | 'unpause' | 'kill' | 'remove';

const SELECTION_KEY = 'containers.selected';

export interface ContainersViewState {
  activeTab: ContainersMainTab;
  detailTab: ContainerDetailTab;
  selectedId: string | null;
  phoneDetailOpen: boolean;
}

const DEFAULT_VIEW_STATE: ContainersViewState = {
  activeTab: 'containers',
  detailTab: 'overview',
  selectedId: null,
  phoneDetailOpen: false,
};

let savedViewState: ContainersViewState = { ...DEFAULT_VIEW_STATE };

export function resetContainersViewStateForTests(): void {
  savedViewState = { ...DEFAULT_VIEW_STATE };
}

if (typeof window !== 'undefined') {
  window.addEventListener('otto:auth-changed', () => {
    savedViewState = { ...DEFAULT_VIEW_STATE };
  });
}

export class ContainersController {
  status = $state.raw<ContainersStatusResp | null>(null);
  statusError = $state<string | null>(null);
  unavailable = $state(false);
  contexts = $state.raw<DockerContextInfo[]>([]);
  runtime = $state.raw<RuntimeStatusResp | null>(null);
  runtimeBusy = $state<'install' | 'start' | 'stop' | 'restart' | null>(null);
  runtimeError = $state<string | null>(null);

  activeTab = $state<ContainersMainTab>(savedViewState.activeTab);
  detailTab = $state<ContainerDetailTab>(savedViewState.detailTab);
  selectedId = $state<string | null>(savedViewState.selectedId);
  phoneDetailOpen = $state(savedViewState.phoneDetailOpen);

  containers = $state.raw<ContainerSummary[]>([]);
  containersTruncated = $state(false);
  containersLoading = $state(false);
  containersError = $state<string | null>(null);

  images = $state.raw<ImageSummary[]>([]);
  imagesUsageUnknown = $state(false);
  imagesLoaded = $state(false);
  imagesLoading = $state(false);
  imagesError = $state<string | null>(null);

  volumes = $state.raw<VolumeSummary[]>([]);
  volumesLoaded = $state(false);
  volumesLoading = $state(false);
  volumesError = $state<string | null>(null);

  networks = $state.raw<NetworkSummary[]>([]);
  networksLoaded = $state(false);
  networksLoading = $state(false);
  networksError = $state<string | null>(null);

  busyIds = $state<Set<string>>(new Set());
  busyStacks = $state<Set<string>>(new Set());
  pulling = $state(false);
  pullJob = $state<ImagePullJob | null>(null);
  switchingContext = $state(false);
  detailRefreshTick = $state(0);
  detailLiveTick = $state(0); // each background list read: re-inspect quietly

  private statusSeq = 0;
  private contextEpoch = 0;
  private containersSeq = 0;
  private imagesSeq = 0;
  private volumesSeq = 0;
  private networksSeq = 0;
  private statusAbort: AbortController | null = null;
  private containersAbort: AbortController | null = null;
  private imagesAbort: AbortController | null = null;
  private volumesAbort: AbortController | null = null;
  private networksAbort: AbortController | null = null;
  private pullAbort: AbortController | null = null;

  private abortResourceLoads(): void {
    this.containersAbort?.abort();
    this.containersAbort = null;
    this.imagesAbort?.abort();
    this.imagesAbort = null;
    this.volumesAbort?.abort();
    this.volumesAbort = null;
    this.networksAbort?.abort();
    this.networksAbort = null;
    this.containersSeq += 1;
    this.imagesSeq += 1;
    this.volumesSeq += 1;
    this.networksSeq += 1;
    this.containersLoading = this.imagesLoading = this.volumesLoading = this.networksLoading = false;
  }

  // Container creation/removal changes image and volume usage and network
  // membership. Retire even in-flight reads before reloading the container list.
  invalidateUsage(refresh = true): void {
    this.abortResourceLoads();
    this.imagesLoaded = this.volumesLoaded = this.networksLoaded = false;
    if (refresh && this.activeTab !== 'containers') void this.loadActiveInventory();
  }

  // Docker lists active endpoints, so network membership can change even
  // when no container is created or removed.
  private invalidateNetworks(): void {
    this.networksAbort?.abort();
    this.networksSeq++;
    this.networksLoading = this.networksLoaded = false;
    if (this.activeTab === 'networks') void this.loadNetworks();
  }

  private clearContextResources(): void {
    this.contextEpoch += 1;
    this.busyIds = new Set();
    this.busyStacks = new Set();
    this.abortResourceLoads();
    this.pullAbort?.abort();
    this.pullAbort = null;
    this.pulling = false;
    this.pullJob = null;
    this.containers = [];
    this.containersTruncated = false;
    this.containersError = null;
    this.images = [];
    this.imagesUsageUnknown = false;
    this.imagesLoaded = false;
    this.imagesError = null;
    this.volumes = [];
    this.volumesLoaded = false;
    this.volumesError = null;
    this.networks = [];
    this.networksLoaded = false;
    this.networksError = null;
    this.selectedId = savedViewState.selectedId = null;
    this.setPhoneDetailOpen(false);
    this.detailRefreshTick += 1;
  }

  dispose(): void {
    this.statusSeq += 1;
    this.contextEpoch += 1;
    this.statusAbort?.abort();
    this.statusAbort = null;
    this.pullAbort?.abort();
    this.pullAbort = null;
    this.abortResourceLoads();
  }

  setActiveTab(tab: ContainersMainTab): void {
    this.activeTab = tab;
    savedViewState.activeTab = tab;
  }

  setDetailTab(tab: ContainerDetailTab): void {
    this.detailTab = tab;
    savedViewState.detailTab = tab;
  }

  setPhoneDetailOpen(open: boolean): void {
    this.phoneDetailOpen = open;
    savedViewState.phoneDetailOpen = open;
  }

  get activeContextKey(): string {
    return this.status ? `${this.status.active_context}::${this.status.socket_path}` : '';
  }

  get activeContextLabel(): string {
    const st = this.status;
    if (!st) return 'the active Docker engine';
    const engine = engineKindLabel(st.engine_kind);
    if (!st.active_context || st.active_context.toLowerCase() === engine.toLowerCase()) {
      return engine;
    }
    return `${engine} (${st.active_context})`;
  }

  get selectedContainer(): ContainerSummary | null {
    return this.selectedId ? (this.containers.find((c) => c.id === this.selectedId) ?? null) : null;
  }

  get reachableFallback(): DockerContextInfo | null {
    return this.contexts.find((c) => c.reachable && !c.is_active) ?? null;
  }

  applyStatus(st: ContainersStatusResp): void {
    const prevKey = this.activeContextKey;
    const nextKey = `${st.active_context}::${st.socket_path}`;
    if (prevKey && prevKey !== nextKey) {
      this.clearContextResources();
    }
    this.status = st;
    if (st.available) this.runtimeError = null;
  }

  refreshStatusOnly(): Promise<boolean> {
    return this.loadStatusAndContexts(false);
  }

  // Full and status-only reads share ownership of the active Docker context.
  async loadStatusAndContexts(includeContexts = true): Promise<boolean> {
    this.statusAbort?.abort();
    const ac = new AbortController();
    this.statusAbort = ac;
    const seq = ++this.statusSeq;
    this.statusError = null;
    this.unavailable = false;
    try {
      const [st, ctxResp, rtResp] = await Promise.all([
        containersApi.status(ac.signal),
        includeContexts ? containersApi.contexts(ac.signal).catch(() => null) : null,
        includeContexts ? containersApi.runtime(ac.signal).catch(() => null) : null,
      ]);
      if (seq !== this.statusSeq || ac.signal.aborted) return false;
      this.applyStatus(st);
      if (ctxResp) this.contexts = ctxResp.contexts;
      if (rtResp) this.runtime = rtResp;
      return st.available;
    } catch (e) {
      if (seq !== this.statusSeq || ac.signal.aborted) return false;
      if (e instanceof ApiError && e.status === 404) {
        this.unavailable = true;
      } else {
        this.statusError = loadErrorText(e);
      }
      return false;
    }
  }

  /** Changes with every read started and engine or tab switch (`containersLive`). */
  readMark = (): string => [this.statusSeq, this.contextEpoch, this.containersSeq, this.imagesSeq, this.volumesSeq, this.networksSeq, this.activeTab].join();

  async loadContainers(): Promise<void> {
    this.containersAbort?.abort();
    const ac = new AbortController();
    this.containersAbort = ac;
    const seq = ++this.containersSeq;
    const epoch = this.contextEpoch;
    this.containersLoading = true;
    this.containersError = null;
    try {
      const resp = await containersApi.list({ all: true }, ac.signal);
      if (seq !== this.containersSeq || epoch !== this.contextEpoch || ac.signal.aborted) return;
      this.containers = resp.containers;
      this.containersTruncated = Boolean(resp.truncated);
      const picked = pickInitialContainer(resp.containers, this.selectedId ?? recallSelection(SELECTION_KEY));
      this.selectedId = picked;
      savedViewState.selectedId = picked;
      if (picked) rememberSelection(SELECTION_KEY, picked);
      this.detailRefreshTick += 1;
    } catch (e) {
      if (seq !== this.containersSeq || epoch !== this.contextEpoch || ac.signal.aborted) return;
      this.containersError = loadErrorText(e);
    } finally {
      if (seq === this.containersSeq && epoch === this.contextEpoch) {
        this.containersLoading = false;
      }
    }
  }

  async loadImages(): Promise<void> {
    this.imagesAbort?.abort();
    const ac = new AbortController();
    this.imagesAbort = ac;
    const seq = ++this.imagesSeq;
    const epoch = this.contextEpoch;
    this.imagesLoading = true;
    this.imagesError = null;
    try {
      const resp = await containersApi.listImages(ac.signal);
      if (seq !== this.imagesSeq || epoch !== this.contextEpoch || ac.signal.aborted) return;
      this.images = resp.images;
      this.imagesUsageUnknown = Boolean(resp.usage_unknown);
      this.imagesLoaded = true;
    } catch (e) {
      if (seq !== this.imagesSeq || epoch !== this.contextEpoch || ac.signal.aborted) return;
      this.imagesError = loadErrorText(e);
    } finally {
      if (seq === this.imagesSeq && epoch === this.contextEpoch) {
        this.imagesLoading = false;
      }
    }
  }

  async loadVolumes(): Promise<void> {
    this.volumesAbort?.abort();
    const ac = new AbortController();
    this.volumesAbort = ac;
    const seq = ++this.volumesSeq;
    const epoch = this.contextEpoch;
    this.volumesLoading = true;
    this.volumesError = null;
    try {
      const resp = await containersApi.listVolumes(ac.signal);
      if (seq !== this.volumesSeq || epoch !== this.contextEpoch || ac.signal.aborted) return;
      this.volumes = resp.volumes;
      this.volumesLoaded = true;
    } catch (e) {
      if (seq !== this.volumesSeq || epoch !== this.contextEpoch || ac.signal.aborted) return;
      this.volumesError = loadErrorText(e);
    } finally {
      if (seq === this.volumesSeq && epoch === this.contextEpoch) {
        this.volumesLoading = false;
      }
    }
  }

  async loadNetworks(): Promise<void> {
    this.networksAbort?.abort();
    const ac = new AbortController();
    this.networksAbort = ac;
    const seq = ++this.networksSeq;
    const epoch = this.contextEpoch;
    this.networksLoading = true;
    this.networksError = null;
    try {
      const resp = await containersApi.listNetworks(ac.signal);
      if (seq !== this.networksSeq || epoch !== this.contextEpoch || ac.signal.aborted) return;
      this.networks = resp.networks;
      this.networksLoaded = true;
    } catch (e) {
      if (seq !== this.networksSeq || epoch !== this.contextEpoch || ac.signal.aborted) return;
      this.networksError = loadErrorText(e);
    } finally {
      if (seq === this.networksSeq && epoch === this.contextEpoch) {
        this.networksLoading = false;
      }
    }
  }

  async loadActiveInventory(): Promise<void> {
    if (this.activeTab === 'containers') await this.loadContainers();
    else if (this.activeTab === 'images') await this.loadImages();
    else if (this.activeTab === 'volumes') await this.loadVolumes();
    else if (this.activeTab === 'networks') await this.loadNetworks();
  }

  async refreshActiveTab(): Promise<void> {
    // When already connected, refresh the selected inventory concurrently
    // instead of gating it behind status, contexts, and Kiri runtime probes.
    if (this.status?.available) {
      const startEpoch = this.contextEpoch;
      const [, ok] = await Promise.all([this.loadActiveInventory(), this.loadStatusAndContexts()]);
      if (ok && this.contextEpoch !== startEpoch) {
        await this.loadActiveInventory();
      }
      return;
    }
    const ok = await this.loadStatusAndContexts();
    if (!ok) return;
    await this.loadActiveInventory();
  }

  switchTab(tab: ContainersMainTab): void {
    this.setActiveTab(tab);
    this.setPhoneDetailOpen(false);
    if (!this.status?.available) return;
    if (tab === 'containers' && this.containers.length === 0 && !this.containersLoading) {
      void this.loadContainers();
    } else if (tab === 'images' && !this.imagesLoaded && !this.imagesLoading) {
      void this.loadImages();
    } else if (tab === 'volumes' && !this.volumesLoaded && !this.volumesLoading) {
      void this.loadVolumes();
    } else if (tab === 'networks' && !this.networksLoaded && !this.networksLoading) {
      void this.loadNetworks();
    }
  }

  selectContainer(id: string, isPhone: boolean, tab?: ContainerDetailTab): void {
    this.selectedId = id;
    savedViewState.selectedId = id;
    rememberSelection(SELECTION_KEY, id);
    if (tab) this.setDetailTab(tab);
    if (isPhone) this.setPhoneDetailOpen(true);
  }

  async handleContainerAction(
    c: ContainerSummary,
    action: ContainerLifecycleAction,
  ): Promise<void> {
    const epoch = this.contextEpoch;
    const prompt = containerActionConfirm(c, action, this.activeContextLabel);
    if (prompt) {
      const ok = await confirmer.ask(prompt.body, {
        title: prompt.title,
        confirmLabel: prompt.confirmLabel,
        danger: prompt.danger,
      });
      if (!ok || epoch !== this.contextEpoch) return;
    }

    const nextBusy = new Set(this.busyIds);
    nextBusy.add(c.id);
    this.busyIds = nextBusy;
    try {
      if (action === 'start') {
        await containersApi.start(c.id);
        toasts.success('Container started', c.name);
      } else if (action === 'stop') {
        await containersApi.stop(c.id);
        toasts.success('Container stopped', c.name);
      } else if (action === 'restart') {
        await containersApi.restart(c.id);
        toasts.success('Container restarted', c.name);
      } else if (action === 'pause') {
        await containersApi.pause(c.id);
        toasts.success('Container paused', c.name);
      } else if (action === 'unpause') {
        await containersApi.unpause(c.id);
        toasts.success('Container resumed', c.name);
      } else if (action === 'kill') {
        await containersApi.kill(c.id, { signal: 'SIGKILL' });
        toasts.success('Container killed', c.name);
      } else if (action === 'remove') {
        const isRunning = c.state.toLowerCase() === 'running';
        await containersApi.remove(c.id, { force: isRunning });
        toasts.success('Container removed', c.name);
        if (epoch !== this.contextEpoch) return;
        this.invalidateUsage();
        if (this.selectedId === c.id) {
          this.phoneDetailOpen = false;
          savedViewState.phoneDetailOpen = false;
        }
      }
      if (epoch === this.contextEpoch) {
        if (action !== 'remove') this.invalidateNetworks();
        await Promise.all([this.refreshStatusOnly(), this.loadContainers()]);
      }
    } catch (e) {
      if (epoch === this.contextEpoch) {
        toastError(`Couldn’t ${action} container`, e);
      }
    } finally {
      if (epoch === this.contextEpoch) {
        const done = new Set(this.busyIds);
        done.delete(c.id);
        this.busyIds = done;
      }
    }
  }

  async handleStackAction(project: string, action: 'start' | 'stop' | 'restart'): Promise<void> {
    const epoch = this.contextEpoch;
    const prompt = stackActionConfirm(
      project,
      action,
      this.activeContextLabel,
      computeStackStats(this.containers).get(project),
    );
    if (prompt) {
      const ok = await confirmer.ask(prompt.body + stackMemberSummary(this.containers, project), {
        title: prompt.title,
        confirmLabel: prompt.confirmLabel,
        danger: prompt.danger,
      });
      if (!ok || epoch !== this.contextEpoch) return;
    }
    const nextBusy = new Set(this.busyStacks);
    nextBusy.add(project);
    this.busyStacks = nextBusy;
    try {
      const res =
        action === 'start'
          ? await containersApi.stackStart(project)
          : action === 'stop'
            ? await containersApi.stackStop(project)
            : await containersApi.stackRestart(project);
      if (epoch !== this.contextEpoch) return;
      this.invalidateNetworks();
      if (res.failed.length > 0) {
        toasts.warn(
          `Stack “${project}” ${action} finished with ${plural(res.failed.length, 'error')}`,
          res.failed.map((f) => `${f.name}: ${f.error}`).join(' · '),
        );
      } else {
        toasts.success(
          `Stack “${project}” ${action === 'start' ? 'started' : action === 'stop' ? 'stopped' : 'restarted'}`,
          plural(res.succeeded.length, 'container'),
        );
      }
      await Promise.all([this.refreshStatusOnly(), this.loadContainers()]);
    } catch (e) {
      if (epoch === this.contextEpoch) {
        toastError(`Couldn’t ${action} stack`, e);
      }
    } finally {
      if (epoch === this.contextEpoch) {
        const done = new Set(this.busyStacks);
        done.delete(project);
        this.busyStacks = done;
      }
    }
  }

  async pullImagePrompt(): Promise<void> {
    if (this.pulling) return;
    const epoch = this.contextEpoch;
    const ref = await confirmer.promptText(
      `Enter an image reference to pull into ${this.activeContextLabel}.`,
      {
        title: 'Pull container image',
        confirmLabel: 'Pull image',
        placeholder: 'postgres:16-alpine',
        validate: (v) => (v.trim() ? null : 'Enter an image name, such as nginx:alpine.'),
      },
    );
    if (!ref || epoch !== this.contextEpoch) return;
    await this.startImagePull(ref.trim());
  }

  async startImagePull(reference: string): Promise<void> {
    if (this.pulling || !reference.trim()) return;
    const epoch = this.contextEpoch;
    const ac = new AbortController();
    this.pullAbort = ac;
    this.pulling = true;
    this.pullJob = {
      reference,
      status: 'running',
      summary: 'Connecting to registry…',
      layers: {},
      digest: null,
      error: null,
      events: [],
    };
    try {
      await postNdjsonStream(
        '/containers/images/pull/stream',
        { reference },
        (raw) => {
          if (epoch !== this.contextEpoch || !this.pullJob) return;
          this.pullJob = applyPullStreamEvent(this.pullJob, raw as PullStreamEvent);
        },
        ac.signal,
      );
      if (epoch !== this.contextEpoch) return;
      const done = this.pullJob;
      if (done?.status === 'error') {
        toasts.error('Couldn’t pull image', done.error ?? done.summary);
        return;
      }
      if (done?.status !== 'done') {
        ac.signal.throwIfAborted();
        throw new Error('The pull stream ended before Docker confirmed completion. Refresh Images and try again.');
      }
      const dig = this.pullJob?.digest;
      toasts.success('Image pulled', dig ? `${reference} (${dig.slice(0, 19)})` : reference);
      await Promise.all([this.refreshStatusOnly(), this.loadImages()]);
    } catch (e) {
      if (epoch !== this.contextEpoch) return;
      if (ac.signal.aborted || isAbortError(e)) {
        if (this.pullJob) {
          this.pullJob = { ...this.pullJob, status: 'canceled', summary: 'Pull canceled', error: null };
        }
        toasts.info('Image pull canceled', reference);
        return;
      }
      if (e instanceof ApiError && e.status === 404) {
        try {
          const res = await containersApi.pullImage({ reference });
          if (epoch !== this.contextEpoch) return;
          this.pullJob = {
            reference: res.reference,
            status: 'done',
            summary: res.status || 'Image pulled',
            layers: {},
            digest: res.digest ?? null,
            error: null,
            events: res.events,
          };
          toasts.success(
            'Image pulled',
            res.digest ? `${res.reference} (${res.digest.slice(0, 19)})` : res.reference,
          );
          await Promise.all([this.refreshStatusOnly(), this.loadImages()]);
          return;
        } catch (fallbackErr) {
          if (epoch !== this.contextEpoch) return;
          e = fallbackErr;
        }
      }
      const msg = loadErrorText(e);
      if (this.pullJob) {
        this.pullJob = { ...this.pullJob, status: 'error', summary: 'Pull failed', error: msg };
      }
      toastError('Couldn’t pull image', e);
    } finally {
      if (this.pullAbort === ac) {
        this.pullAbort = null;
        this.pulling = false;
      }
    }
  }

  cancelImagePull(): void {
    this.pullAbort?.abort();
  }

  dismissImagePull(): void {
    if (this.pulling) return;
    this.pullJob = null;
  }

  async handleSystemPrune(): Promise<void> {
    const epoch = this.contextEpoch;
    const ctxLabel = this.activeContextLabel;
    const engineKey = this.activeContextKey;
    const ok = await confirmer.ask(
      `Remove all stopped containers, unused networks, and dangling images on ${ctxLabel}? Running containers and named volumes are kept.`,
      {
        title: 'Prune unused container resources',
        confirmLabel: 'Prune resources',
        danger: true,
      },
    );
    if (!ok || epoch !== this.contextEpoch) return;
    try {
      const res = await containersApi.systemPrune({ include_volumes: false, all_unused_images: false }, { expectedEngine: engineKey });
      if (epoch !== this.contextEpoch) return;
      const total =
        res.containers_deleted.length +
        res.images_deleted.length +
        res.networks_deleted.length +
        res.volumes_deleted.length;
      const errors = res.errors ?? [];
      if (errors.length > 0) {
        const deletedNote =
          total > 0
            ? `Removed ${plural(total, 'item')}${res.space_reclaimed_bytes > 0 ? ` (${formatBytes(res.space_reclaimed_bytes)})` : ''}. `
            : '';
        toasts.warn(
          'System prune partially completed',
          `${deletedNote}Failed: ${errors.map((e) => `${e.phase} (${e.error})`).join(' · ')}`,
        );
      } else {
        toasts.success(
          total > 0 ? `Pruned ${plural(total, 'item')}` : 'Nothing to prune',
          res.space_reclaimed_bytes > 0 ? `Reclaimed ${formatBytes(res.space_reclaimed_bytes)}` : undefined,
        );
      }
    } catch (e) {
      if (epoch === this.contextEpoch) {
        toastError('Couldn’t prune container resources', e);
      }
    } finally {
      if (epoch === this.contextEpoch) {
        this.invalidateUsage(false);
        // The container tab reuses any nonempty list on return. A prune
        // elsewhere can remove stopped containers even on a partial failure.
        const containers = this.activeTab !== 'containers' ? this.loadContainers() : null;
        await Promise.all([containers, this.refreshActiveTab()]);
      }
    }
  }

  async installRuntime(startAfterInstall = true): Promise<void> {
    if (this.runtimeBusy || this.runtime?.installing) return;
    this.runtimeBusy = 'install';
    this.runtimeError = null;
    try {
      const rt = await containersApi.installRuntime({ start_after_install: startAfterInstall });
      this.runtime = rt;
      this.invalidateUsage(false);
      if (rt.install_error) {
        this.runtimeError = rt.install_error;
        toasts.error('Couldn’t install Kiri runtime', rt.install_error);
      } else {
        toasts.success(
          rt.running ? 'Kiri runtime installed and started' : 'Kiri runtime installed',
          rt.binary_path ?? rt.socket_path,
        );
      }
      await this.refreshActiveTab();
    } catch (e) {
      this.runtimeError = loadErrorText(e);
      toastError('Couldn’t install Kiri runtime', e);
    } finally {
      this.runtimeBusy = null;
    }
  }

  async startRuntime(): Promise<void> {
    if (this.runtimeBusy) return;
    this.runtimeBusy = 'start';
    this.runtimeError = null;
    try {
      const rt = await containersApi.startRuntime();
      this.runtime = rt;
      this.invalidateUsage(false);
      toasts.success('Kiri runtime started', rt.socket_path);
      await this.refreshActiveTab();
    } catch (e) {
      this.runtimeError = loadErrorText(e);
      toastError('Couldn’t start Kiri runtime', e);
    } finally {
      this.runtimeBusy = null;
    }
  }

  async stopRuntime(): Promise<void> {
    if (this.runtimeBusy) return;
    const isKiri = this.status?.engine_kind === 'kiri';
    const prompt = runtimeActionConfirm('stop', isKiri, isKiri ? (this.status?.containers_running ?? 0) : null, this.activeContextLabel);
    if (prompt && !(await confirmer.ask(prompt.body, { title: prompt.title, confirmLabel: prompt.confirmLabel, danger: prompt.danger }))) return;
    this.runtimeBusy = 'stop';
    this.runtimeError = null;
    try {
      this.runtime = await containersApi.stopRuntime();
      toasts.info('Kiri runtime stopped');
      await this.refreshActiveTab();
    } catch (e) {
      this.runtimeError = loadErrorText(e);
      toastError('Couldn’t stop Kiri runtime', e);
    } finally {
      this.runtimeBusy = null;
    }
  }

  async restartRuntime(): Promise<void> {
    if (this.runtimeBusy) return;
    const isKiri = this.status?.engine_kind === 'kiri';
    const prompt = runtimeActionConfirm('restart', isKiri, isKiri ? (this.status?.containers_running ?? 0) : null, this.activeContextLabel);
    if (prompt && !(await confirmer.ask(prompt.body, { title: prompt.title, confirmLabel: prompt.confirmLabel, danger: prompt.danger }))) return;
    this.runtimeBusy = 'restart';
    this.runtimeError = null;
    try {
      const rt = await containersApi.restartRuntime();
      this.runtime = rt;
      toasts.success('Kiri runtime restarted', rt.socket_path);
      await this.refreshActiveTab();
    } catch (e) {
      this.runtimeError = loadErrorText(e);
      toastError('Couldn’t restart Kiri runtime', e);
    } finally {
      this.runtimeBusy = null;
    }
  }

  async handleSelectContext(ctx: DockerContextInfo): Promise<void> {
    if (this.switchingContext) return;
    this.switchingContext = true;
    try {
      const updated = await containersApi.selectContext({ name: ctx.name });
      this.contexts = updated.contexts;
      this.status = null; // Wait for the new engine before rendering its inventory.
      this.clearContextResources();
      toasts.info('Switched Docker context', `${ctx.name} (${ctx.socket_path})`);
      await this.refreshActiveTab();
    } catch (e) {
      toastError('Couldn’t switch Docker context', e);
    } finally {
      this.switchingContext = false;
    }
  }
}
