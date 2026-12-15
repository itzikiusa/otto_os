import { browser } from '../../lib/stores/browser.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { localName, type FileInput } from './localFile';

// These tabs belong to the opening pane. Neither File handles nor host
// paths belong in the shared browser tab database, URLs or localStorage.
export function fileTabs() {
  type Item = { id: string; title: string; url: string; mode: 'file'; input: FileInput; back: string | null };
  let files = $state.raw<Item[]>([]);
  let selected = $state<string | null>(null);
  let counter = 0;
  $effect(() => {
    void ws.currentId;
    files = [];
    selected = null;
  });
  $effect(() => { if (browser.activeId) selected = null; });
  const active = $derived(browser.activeId ? undefined : files.find(f => f.id === selected));
  function select(id: string | null) {
    browser.deselect();
    selected = id;
  }
  function open(input: FileInput) {
    const url = typeof input === 'string' ? input : input.name;
    let title = url;
    if (typeof input === 'string') {
      try { title = localName(input); } catch { /* The preview shows the path error. */ }
    }
    const id = active?.id ?? `local-${++counter}`;
    const tab: Item = { id, title, url, mode: 'file', input, back: active?.back ?? browser.activeId };
    files = active ? files.map(f => f.id === id ? tab : f) : [...files, tab];
    select(id);
  }
  function close(id: string) {
    const closing = active;
    const index = files.findIndex(f => f.id === id);
    files = files.filter(f => f.id !== id);
    if (closing?.id !== id) return;
    const back = browser.tabs.find(t => t.id === closing.back);
    if (back) browser.select(back.id);
    else select(files[Math.max(0, index - 1)]?.id ?? null);
  }
  return { get files() { return files; }, get active() { return active; }, select, open, close };
}
