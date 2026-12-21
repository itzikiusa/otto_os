// Read the same flags that drive each editor's save and navigation guards.
// No editor imports at boot, no draft contents, and no replay or implicit save.
export interface EditState {
  dirty?: boolean;
  saving?: boolean;
  pending?: boolean;
}

export interface LocalWork extends EditState {
  label: string;
}

const eventName = 'otto:collect-local-work';

export function trackLocalEdits(label: string, read: () => EditState, target: EventTarget = window): () => void {
  const report = (event: Event) => {
    const rows = (event as CustomEvent<LocalWork[]>).detail;
    try {
      const { dirty, saving, pending } = read();
      rows.push({ label, dirty, saving, pending });
    } catch {
      // A transitioning editor must never be mistaken for a saved one.
      rows.push({ label, pending: true });
    }
  };
  target.addEventListener(eventName, report);
  return () => target.removeEventListener(eventName, report);
}

export function collectPendingLocalEdits(target: EventTarget, panes: Iterable<HTMLIFrameElement> = []): LocalWork[] {
  const rows: LocalWork[] = [];
  const collect = (host: EventTarget) => host.dispatchEvent(new CustomEvent(eventName, { detail: rows }));
  collect(target);
  // The host reloads its same-origin embedded pane as well. Do not ask
  // arbitrary frames (e.g. web previews) to inspect or supply editor state.
  for (const pane of panes) {
    try {
      if (pane.contentWindow) collect(pane.contentWindow);
    } catch {
      rows.push({ label: 'Side pane', pending: true });
    }
  }
  return rows;
}

/** Ignore the first install, dropped controllers and repeated claims during
 * one update. The notice remains available until the user explicitly reloads. */
export function onPwaReplacement(workers: Pick<ServiceWorkerContainer, 'controller' | 'addEventListener'>, show: () => void): void {
  let controlled = !!workers.controller;
  let shown = false;
  workers.addEventListener('controllerchange', () => {
    if (shown || !workers.controller) return;
    if (!controlled) {
      controlled = true;
      return;
    }
    shown = true;
    show();
  });
}
