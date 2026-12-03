// Reactive state & actions controller for the Containers module.
// Keeps `ContainersPage.svelte` focused on layout/chrome (<400 LOC).

import { containersApi } from '../../lib/api/containers';
import { ApiError } from '../../lib/api/client';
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
  engineKindLabel,
  pickInitialContainer,
  type ContainerDetailTab,
  type ContainersMainTab,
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
  status = $state<ContainersStatusResp | null>(null);
  statusError = $state<string | null>(null);
  unavailable = $state(false);
  contexts = $state.raw<DockerContextInfo[]>([]);
  runtime = $state<RuntimeStatusResp | null>(null);
  runtimeBusy = $state<'install' | 'start' | 'stop' | 'restart' | null>(null);
  runtimeError = $state<string | null>(null);

  activeTab = $state<ContainersMainTab>(savedViewState.activeTab);
  detailTab = $state<ContainerDetailTab>(savedViewState.detailTab);
  selectedId = $state<string | null>(savedViewState.selectedId);
  phoneDetailOpen = $state(savedViewState.phoneDetailOpen);

  containers = $state.raw<ContainerSummary[]>([]);
  containersLoading = $state(false);
  containersError = $state<string | null>(null);

  images = $state.raw<ImageSummary[]>([]);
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
  switchingContext = $state(false);
  detailRefreshTick = $state(0);

  private bootSeq = 0;
  private statusSeq = 0;
  private contextEpoch = 0;
  private containersSeq = 0;
  private imagesSeq = 0;
  private volumesSeq = 0;
  private networksSeq = 0;
  private bootAbort: AbortController | null = null;
  private statusAbort: AbortController | null = null;
  private containersAbort: AbortController | null = null;
  private imagesAbort: AbortController | null = null;
  private volumesAbort: AbortController | null = null;
  private networksAbort: AbortController | null = null;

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
    this.containersLoading = false;
    this.imagesLoading = false;
    this.volumesLoading = false;
    this.networksLoading = false;
  }

  private clearContextResources(): void {
    this.contextEpoch += 1;
    this.abortResourceLoads();
    this.containers = [];
    this.containersError = null;
    this.images = [];
    this.imagesLoaded = false;
    this.imagesError = null;
    this.volumes = [];
    this.volumesLoaded = false;
    this.volumesError = null;
    this.networks = [];
    this.networksLoaded = false;
    this.networksError = null;
    this.selectedId = null;
    savedViewState.selectedId = null;
    this.phoneDetailOpen = false;
    savedViewState.phoneDetailOpen = false;
    this.detailRefreshTick += 1;
  }

  dispose(): void {
    this.bootSeq += 1;
    this.statusSeq += 1;
    this.contextEpoch += 1;
    this.bootAbort?.abort();
    this.bootAbort = null;
    this.statusAbort?.abort();
    this.statusAbort = null;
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

  private applyStatus(st: ContainersStatusResp): void {
    const prevKey = this.activeContextKey;
    const nextKey = `${st.active_context}::${st.socket_path}`;
    if (prevKey && prevKey !== nextKey) {
      this.clearContextResources();
    }
    this.status = st;
    if (st.available) this.runtimeError = null;
  }

  async refreshStatusOnly(): Promise<boolean> {
    this.statusAbort?.abort();
    const ac = new AbortController();
    this.statusAbort = ac;
    const seq = ++this.statusSeq;
    try {
      const st = await containersApi.status(ac.signal);
      if (seq !== this.statusSeq || ac.signal.aborted) return false;
      this.applyStatus(st);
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

  async loadStatusAndContexts(): Promise<boolean> {
    this.bootAbort?.abort();
    const ac = new AbortController();
    this.bootAbort = ac;
    const seq = ++this.bootSeq;
    this.statusError = null;
    this.unavailable = false;
    try {
      const [st, ctxResp, rtResp] = await Promise.all([
        containersApi.status(ac.signal),
        containersApi.contexts(ac.signal).catch(() => null),
        containersApi.runtime(ac.signal).catch(() => null),
      ]);
      if (seq !== this.bootSeq || ac.signal.aborted) return false;
      this.applyStatus(st);
      if (ctxResp) this.contexts = ctxResp.contexts;
      if (rtResp) this.runtime = rtResp;
      return st.available;
    } catch (e) {
      if (seq !== this.bootSeq || ac.signal.aborted) return false;
      if (e instanceof ApiError && e.status === 404) {
        this.unavailable = true;
      } else {
        this.statusError = loadErrorText(e);
      }
      return false;
    }
  }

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

  async refreshActiveTab(): Promise<void> {
    const ok = await this.loadStatusAndContexts();
    if (!ok) return;
    if (this.activeTab === 'containers') await this.loadContainers();
    else if (this.activeTab === 'images') await this.loadImages();
    else if (this.activeTab === 'volumes') await this.loadVolumes();
    else if (this.activeTab === 'networks') await this.loadNetworks();
  }

  switchTab(tab: ContainersMainTab): void {
    this.activeTab = tab;
    savedViewState.activeTab = tab;
    this.phoneDetailOpen = false;
    savedViewState.phoneDetailOpen = false;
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
    if (tab) {
      this.detailTab = tab;
      savedViewState.detailTab = tab;
    }
    if (isPhone) {
      this.phoneDetailOpen = true;
      savedViewState.phoneDetailOpen = true;
    }
  }

  async handleContainerAction(
    c: ContainerSummary,
    action: ContainerLifecycleAction,
  ): Promise<void> {
    const epoch = this.contextEpoch;
    const ctxLabel = this.activeContextLabel;
    if (action === 'remove') {
      const isRunning = c.state.toLowerCase() === 'running';
      const ok = await confirmer.ask(
        isRunning
          ? `Force remove running container “${c.name}” on ${ctxLabel}? The container will be stopped immediately and its writable layer deleted.`
          : `Remove container “${c.name}” from ${ctxLabel}? Its writable filesystem layer will be deleted.`,
        {
          title: 'Remove container',
          confirmLabel: isRunning ? 'Force remove container' : 'Remove container',
          danger: true,
        },
      );
      if (!ok || epoch !== this.contextEpoch) return;
    } else if (action === 'kill') {
      const ok = await confirmer.ask(
        `Force-kill container “${c.name}” on ${ctxLabel} with SIGKILL? In-flight work inside the container will terminate immediately.`,
        {
          title: 'Kill container',
          confirmLabel: 'Kill container',
          danger: true,
        },
      );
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
        if (this.selectedId === c.id) {
          this.phoneDetailOpen = false;
          savedViewState.phoneDetailOpen = false;
        }
      }
      if (epoch === this.contextEpoch) {
        await Promise.all([this.refreshStatusOnly(), this.loadContainers()]);
      }
    } catch (e) {
      if (epoch === this.contextEpoch) {
        toastError(`Couldn’t ${action} container`, e);
      }
    } finally {
      const done = new Set(this.busyIds);
      done.delete(c.id);
      this.busyIds = done;
    }
  }

  async handleStackAction(project: string, action: 'start' | 'stop' | 'restart'): Promise<void> {
    const epoch = this.contextEpoch;
    const ctxLabel = this.activeContextLabel;
    if (action === 'stop') {
      const ok = await confirmer.ask(
        `Stop all running containers in Compose stack “${project}” on ${ctxLabel}?`,
        {
          title: 'Stop Compose stack',
          confirmLabel: 'Stop stack',
          danger: true,
        },
      );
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
      const done = new Set(this.busyStacks);
      done.delete(project);
      this.busyStacks = done;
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
    this.pulling = true;
    try {
      const res = await containersApi.pullImage({ reference: ref });
      if (epoch !== this.contextEpoch) return;
      toasts.success(
        'Image pulled',
        res.digest ? `${res.reference} (${res.digest.slice(0, 19)})` : res.reference,
      );
      await Promise.all([this.refreshStatusOnly(), this.loadImages()]);
    } catch (e) {
      if (epoch === this.contextEpoch) {
        toastError('Couldn’t pull image', e);
      }
    } finally {
      this.pulling = false;
    }
  }

  async handleSystemPrune(): Promise<void> {
    const epoch = this.contextEpoch;
    const ctxLabel = this.activeContextLabel;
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
      const res = await containersApi.systemPrune({ include_volumes: false, all_unused_images: false });
      if (epoch !== this.contextEpoch) return;
      const total =
        res.containers_deleted.length +
        res.images_deleted.length +
        res.networks_deleted.length +
        res.volumes_deleted.length;
      toasts.success(
        total > 0 ? `Pruned ${plural(total, 'item')}` : 'Nothing to prune',
        res.space_reclaimed_bytes > 0 ? `Reclaimed ${formatBytes(res.space_reclaimed_bytes)}` : undefined,
      );
      this.imagesLoaded = false;
      this.volumesLoaded = false;
      this.networksLoaded = false;
      await this.refreshActiveTab();
    } catch (e) {
      if (epoch === this.contextEpoch) {
        toastError('Couldn’t prune container resources', e);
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
      this.imagesLoaded = false;
      this.volumesLoaded = false;
      this.networksLoaded = false;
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
      this.imagesLoaded = false;
      this.volumesLoaded = false;
      this.networksLoaded = false;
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
    const isKiriActive = this.status?.engine_kind === 'kiri';
    const runningCount = isKiriActive ? (this.status?.containers_running ?? 0) : null;
    const prompt = isKiriActive
      ? runningCount && runningCount > 0
        ? `Stop the embedded Kiri runtime? ${plural(runningCount, 'running Kiri container')} will be stopped.`
        : 'Stop the embedded Kiri runtime? You can start it again at any time from Containers.'
      : `Stop the embedded Kiri runtime? Any containers currently running inside Kiri will be stopped (${this.activeContextLabel} is currently active and won’t be affected).`;
    const ok = await confirmer.ask(prompt, {
      title: 'Stop Kiri runtime',
      confirmLabel: 'Stop Kiri runtime',
      danger: true,
    });
    if (!ok) return;
    this.runtimeBusy = 'stop';
    this.runtimeError = null;
    try {
      const rt = await containersApi.stopRuntime();
      this.runtime = rt;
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
    const isKiriActive = this.status?.engine_kind === 'kiri';
    const runningCount = isKiriActive ? (this.status?.containers_running ?? 0) : null;
    if (!isKiriActive || (runningCount !== null && runningCount > 0)) {
      const prompt = isKiriActive
        ? `Restart the embedded Kiri runtime? ${plural(runningCount ?? 0, 'running Kiri container')} will be interrupted during restart.`
        : `Restart the embedded Kiri runtime? Any containers currently running inside Kiri will be interrupted (${this.activeContextLabel} is currently active and won’t be affected).`;
      const ok = await confirmer.ask(prompt, {
        title: 'Restart Kiri runtime',
        confirmLabel: 'Restart Kiri runtime',
        danger: true,
      });
      if (!ok) return;
    }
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
