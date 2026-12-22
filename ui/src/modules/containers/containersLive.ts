// Background refresh for the open Containers page. Docker has no push to Otto
// and containers change from anywhere (a terminal, another window, an agent, a
// crash), so the page re-reads the engine status and the tab on screen.
//
// Quiet: no loading state, a failed read keeps what is shown, and nothing is
// applied over a read or an action the person started meanwhile.
import { containersApi } from '../../lib/api/containers';
import { keepIfSame, keepRows } from '../../lib/quietRead';
import type { ContainersController } from './containersStore.svelte';
import { pickInitialContainer } from './containers-util';
import type { ContainersListResp, ContainersStatusResp } from '../../lib/api/types/containers';

const CONTAINERS_MS = 5_000;
const INVENTORY_MS = 15_000;
/** Contexts and the Kiri runtime (each context's socket is probed). */
const ENGINES_EVERY_MS = 30_000;

/** Cadence for what is on screen: containers move faster than images. */
export function containersLiveMs(ctrl: ContainersController): number {
  return ctrl.activeTab === 'containers' || !ctrl.status?.available ? CONTAINERS_MS : INVENTORY_MS;
}

function busy(ctrl: ContainersController): boolean {
  return (
    ctrl.busyIds.size > 0 || ctrl.busyStacks.size > 0 || ctrl.switchingContext || ctrl.runtimeBusy !== null ||
    ctrl.containersLoading || ctrl.imagesLoading || ctrl.volumesLoading || ctrl.networksLoading
  );
}

/** The selection stays, and moves only when its container is gone: first to
 *  the one recreated under its name (`docker compose up`). */
function applyContainers(ctrl: ContainersController, resp: ContainersListResp): void {
  const was = ctrl.selectedContainer;
  ctrl.containers = keepRows(ctrl.containers, resp.containers, (c) => c.id);
  ctrl.containersTruncated = Boolean(resp.truncated);
  ctrl.containersError = null;
  if (!ctrl.selectedContainer) {
    const again = was && ctrl.containers.find((c) => c.name === was.name);
    if (was && !again) ctrl.setPhoneDetailOpen(false);
    const next = again?.id ?? pickInitialContainer(ctrl.containers);
    if (next) ctrl.selectContainer(next, false);
    else ctrl.selectedId = null;
  }
  ctrl.detailLiveTick += 1;
}

function readActive(ctrl: ContainersController, signal: AbortSignal): Promise<() => void> {
  switch (ctrl.activeTab) {
    case 'images':
      return containersApi.listImages(signal).then((r) => () => {
        ctrl.images = keepRows(ctrl.images, r.images, (i) => i.id);
        ctrl.imagesUsageUnknown = Boolean(r.usage_unknown);
        ctrl.imagesLoaded = true;
        ctrl.imagesError = null;
      });
    case 'volumes':
      return containersApi.listVolumes(signal).then((r) => () => {
        ctrl.volumes = keepRows(ctrl.volumes, r.volumes, (v) => v.name);
        ctrl.volumesLoaded = true;
        ctrl.volumesError = null;
      });
    case 'networks':
      return containersApi.listNetworks(signal).then((r) => () => {
        ctrl.networks = keepRows(ctrl.networks, r.networks, (n) => n.id);
        ctrl.networksLoaded = true;
        ctrl.networksError = null;
      });
    default:
      return containersApi.list({ all: true }, signal).then((r) => () => applyContainers(ctrl, r));
  }
}

/** One poller run for `ctrl`; resolves `false` on failure (the poller backs off). */
export function containersLiveRun(ctrl: ContainersController): (signal: AbortSignal) => Promise<boolean> {
  let enginesAt = Date.now();
  let offlineReads = 0;

  const applyStatus = (st: ContainersStatusResp): boolean => {
    // One slow answer must not close an open terminal: two in a row do.
    offlineReads = st.available ? 0 : offlineReads + 1;
    if (!st.available && ctrl.status?.available && offlineReads < 2) return false;
    const next = keepIfSame(ctrl.status, st);
    if (next !== ctrl.status) ctrl.applyStatus(st);
    ctrl.statusError = null;
    ctrl.unavailable = false;
    return true;
  };

  return async (signal) => {
    if (busy(ctrl)) return true;
    const mark = ctrl.readMark();
    const engines = Date.now() - enginesAt >= ENGINES_EVERY_MS || !ctrl.status?.available;
    try {
      const wasUp = !!ctrl.status?.available;
      const [st, apply, contexts, runtime] = await Promise.all([
        containersApi.status(signal),
        wasUp ? readActive(ctrl, signal).catch(() => null) : null,
        engines ? containersApi.contexts(signal).catch(() => null) : null,
        engines ? containersApi.runtime(signal).catch(() => null) : null,
      ]);
      if (signal.aborted || busy(ctrl) || mark !== ctrl.readMark()) return true;
      const engine = ctrl.activeContextKey;
      if (!applyStatus(st)) return true;
      if (engines) enginesAt = Date.now();
      if (contexts) ctrl.contexts = keepIfSame(ctrl.contexts, contexts.contexts);
      if (runtime) ctrl.runtime = keepIfSame(ctrl.runtime, runtime);
      if (!st.available) return true;
      // The engine came up, or another window switched it: its lists are new.
      if (!wasUp || engine !== ctrl.activeContextKey) {
        await ctrl.loadActiveInventory();
        return true;
      }
      apply?.();
      return apply !== null;
    } catch {
      return false;
    }
  };
}
