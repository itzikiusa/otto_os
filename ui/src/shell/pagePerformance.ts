import { safeJsonParse } from '../lib/safeJson.ts';
// Route measurements only store module keys. No URLs, file names or user data.
const seen = new Set<string>();
const recentKey = 'otto:recent-pages';
export function recentPages(): string[] {
  try {
    const value: unknown = safeJsonParse<unknown>(localStorage.getItem(recentKey), []);
    return Array.isArray(value) ? value.filter(v => typeof v === 'string').slice(0, 8) : [];
  } catch { return []; }
}

/** First actionable content in the active page, excluding shell and loading chrome.
 * A bounded sample handles delayed editors without observing live logs forever. */
export function measureReady(key: string, start: number, signal: AbortSignal): void {
  const phase = seen.has(key) ? 'warm' : 'cold';

  try { localStorage.setItem(recentKey, JSON.stringify([key, ...recentPages().filter(v => v !== key)].slice(0, 8))); }
  catch { /* storage disabled */ }
  const selector = [
    '.cm-content[contenteditable=true]', 'textarea:enabled', '[role=log]', '.xterm-screen',
    '.page-body button:enabled', '.page-body input:enabled', '.page-body tbody td',
    '.page-body [role=listitem]', '.page-body a[href]', '.page-body .empty-state',
    '[data-testid=settings-nav] input:enabled', '[data-testid=agents-new]', '[data-testid=runtime-composer]',
  ].join(',');
  let timer = 0;
  function sample() {
    if (signal.aborted || performance.now() - start >= 15_000) return;
    const root = document.querySelector('[data-shell-center] #app-content');
    for (const node of root?.querySelectorAll<HTMLElement>(selector) ?? []) {
      if (node.closest('[inert], [aria-hidden=true], [aria-busy=true], [aria-disabled=true]')) continue;
      const r = node.getBoundingClientRect();
      if (!r.width || !r.height || r.bottom <= 0 || r.right <= 0 || r.top >= innerHeight || r.left >= innerWidth) continue;
      const hit = document.elementFromPoint(Math.min(innerWidth - 1, Math.max(0, r.left + r.width / 2)),
        Math.min(innerHeight - 1, Math.max(0, r.top + r.height / 2)));
      if (!hit || !node.contains(hit)) continue;
      const name = 'otto:page-ready';
      const detail = { key, phase, elapsed: performance.now() - start };
      if (performance.getEntriesByName(name).length >= 200) performance.clearMarks(name);
      seen.add(key);
      performance.mark(name, { detail });
      return;
    }
    timer = window.setTimeout(sample, 80);
  }
  signal.addEventListener('abort', () => clearTimeout(timer), { once: true });
  requestAnimationFrame(sample);
}

export function readinessSummary(entries: PerformanceEntry[]) {
  const groups = new Map<string, number[]>();
  for (const entry of entries) {
    if (entry.name !== 'otto:page-ready') continue;
    const { key, phase, elapsed } = (entry as PerformanceMark).detail ?? {};
    if (!Number.isFinite(elapsed)) continue;
    const id = key + '/' + phase;
    const times = groups.get(id) ?? [];
    times.push(elapsed);
    groups.set(id, times);
  }
  return Array.from(groups, ([id, times]) => {
    times.sort((a,b) => a-b);
    return { id, samples: times.length, p50: times[Math.ceil(times.length * .5)-1], p95: times[Math.ceil(times.length * .95)-1] };
  });
}
