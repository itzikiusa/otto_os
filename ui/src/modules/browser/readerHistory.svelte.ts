import { untrack } from 'svelte';
import { browser } from '../../lib/stores/browser.svelte';

export function readerHistory() {
  // Per-tab Reader Back/Forward history (Codex UX #118).
  const readerHistory = new Map<string, { stack: string[]; idx: number }>();
  let readerHistoryTick = $state(0);
  function recordReaderVisit(tabId: string, url: string): void {
    if (!tabId || !url) return;
    const e = readerHistory.get(tabId);
    if (!e) { readerHistory.set(tabId, { stack: [url], idx: 0 }); readerHistoryTick++; return; }
    if (e.stack[e.idx] === url) return;
    e.stack.splice(e.idx + 1);
    e.stack.push(url);
    if (e.stack.length > 50) e.stack.shift();
    e.idx = e.stack.length - 1;
    readerHistoryTick++;
  }
  $effect(() => {
    const tab = browser.activeTab;
    if (tab && tab.mode === 'reader' && tab.url) untrack(() => recordReaderVisit(tab.id, tab.url));
  });
  const activeReaderEntry = $derived.by(() => {
    void readerHistoryTick;
    const tab = browser.activeTab;
    return tab && tab.mode === 'reader' ? (readerHistory.get(tab.id) ?? null) : null;
  });
  $effect(() => { const alive = new Set(browser.tabs.map((t) => t.id)); for (const id of readerHistory.keys()) if (!alive.has(id)) readerHistory.delete(id); });
  return { recordReaderVisit, moved: () => readerHistoryTick++, activeEntry: () => activeReaderEntry };
}
