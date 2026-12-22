// The open object drawer keeps up with the cluster: the section on screen is
// re-read quietly (one `kubectl` call for the tab shown, never the others).
// Logs, terminal, pods, metrics and HTTP have their own reads.
import { untrack } from 'svelte';
import { usePageActive } from '../../lib/pageActive.svelte';
import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
import type { Poller } from '../../lib/poll';
import { fetchResourceSections } from '../../lib/k8s/extApi';
import { k8s, type K8sDrawerTab } from '../../lib/stores/k8s.svelte';
import type { K8sDetailSection, K8sResourceDetail, K8sResourceKind, K8sRow } from '../../lib/api/types';

const DRAWER_MS = 30_000;

/** What each tab shows of the object (Events also shows the pod's last crash). */
const SECTIONS: Partial<Record<K8sDrawerTab, K8sDetailSection[]>> = {
  overview: ['manifest'],
  manifest: ['manifest'],
  describe: ['describe'],
  events: ['manifest', 'events'],
};

export interface DrawerLive {
  target: () => { clusterId: string; kind: K8sResourceKind; ns: string; name: string; uid: string };
  tab: () => K8sDrawerTab;
  row: () => K8sRow | null;
  /** The drawer's own load or Refresh is running. */
  busy: () => boolean;
  apply: (d: K8sResourceDetail) => void;
}

/** Text picked in the drawer would be lost by new content: wait. */
function pickingText(): boolean {
  const sel = typeof document === 'undefined' ? null : document.getSelection();
  if (!sel || sel.isCollapsed) return false;
  const node = sel.anchorNode;
  const el = node instanceof Element ? node : node?.parentElement;
  return !!el?.closest('[id^="k8s-panel-"]');
}

/** The table row says the object moved on (not its age or usage figures). */
export function rowState(r: K8sRow | null): string {
  return r ? [r.status, r.health, r.ready, r.restarts, r.node, r.ip].join('|') : '';
}

/** Call during component init. */
export function followDrawer(o: DrawerLive): void {
  const active = usePageActive();
  const live = (): boolean => active() && k8s.autoRefresh && !!SECTIONS[o.tab()];
  const read = async (signal: AbortSignal): Promise<boolean> => {
    const tab = o.tab();
    const sections = SECTIONS[tab];
    if (!sections || o.busy() || pickingText()) return true;
    const { clusterId, kind, ns, name, uid } = o.target();
    const d = await fetchResourceSections(clusterId, kind, ns, name, sections, uid || undefined, signal);
    if (!signal.aborted && !o.busy() && tab === o.tab() && !pickingText()) o.apply(d);
    return true;
  };
  let poller: Poller | null = null;
  $effect(() => {
    const p = untrack(() => pagePollWhileVisible(read, { ms: DRAWER_MS, immediate: false }, live));
    poller = p;
    return () => p.stop();
  });
  // The row moved, or a tab read earlier is shown again: now, not in 30 s.
  let seen: string | undefined;
  $effect(() => {
    const now = `${o.tab()}\n${rowState(o.row())}`;
    const moved = seen !== undefined && seen !== now;
    seen = now;
    if (moved && untrack(live)) poller?.now({ background: true });
  });
}
