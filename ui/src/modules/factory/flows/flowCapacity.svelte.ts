import { api } from '../../../lib/api/client';

// Mirror SessionManager::thread_max_linked_open for the launch preview and
// the live workspace. Failed reads leave the effective limit unknown.
export function linkedLimit() {
  let limit = $state<number | null>(null);
  $effect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    async function refresh() {
      try {
        const caps = await api.get<{ thread_max_linked_open?: number }>('/settings', signal);
        const n = caps.thread_max_linked_open;
        if (!signal.aborted) limit = typeof n === 'number' && Number.isInteger(n) ? Math.max(1, Math.min(100, n)) : 20;
      } catch {
        if (!signal.aborted) limit = null;
      }
    }
    void refresh();
    window.addEventListener('focus', refresh, { signal });
    return () => controller.abort();
  });
  return { get value() { return limit; } };
}
