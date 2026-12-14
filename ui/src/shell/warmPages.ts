import { idleQueue } from '../lib/prefetchPlan';
import { resolveOrder, visibleOrder, type SidebarModule } from '../lib/sidebar';
import { auth } from '../lib/stores/auth.svelte';
import { ui } from '../lib/stores/ui.svelte';
import { prefetchPagesWhenIdle } from './idlePrefetch';
import { recentPages } from './pagePerformance';
import { pageKeyOf } from './pages.svelte';

/** The window can close or become ineligible during either async read. */
export async function warmPages(modules: SidebarModule[], current: string, allowed: () => boolean, signal: AbortSignal) {
  const owner = auth.me;
  const active = () => !signal.aborted && owner === auth.me && allowed();
  if (!owner || !active()) return;
  const visible = visibleOrder(resolveOrder(modules, ui.sidebarOrder), ui.sidebarHidden).map(m => m.id);
  const queue = await idleQueue(visible, ui.sidebarFavorites, id => pageKeyOf(id.split('/')), current, recentPages(), signal);
  if (!queue.length || !active()) return;
  const stop = prefetchPagesWhenIdle(queue, 400, active);
  signal.addEventListener('abort', stop, { once: true });
}
