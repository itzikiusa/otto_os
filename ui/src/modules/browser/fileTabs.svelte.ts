import { newId } from '../../lib/id';
import { browser } from '../../lib/stores/browser.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { localName, type FileInput } from './localFile';
import { localPages } from './localPages.svelte';
import { pageState } from './native/pageState.svelte';

// These tabs belong to the opening pane. Neither File handles nor host
// paths belong in the shared browser tab database, URLs or localStorage.
export function fileTabs() {
  type Item = { id: string; title: string; url: string; mode: 'file'; input: FileInput; back: string | null };
  let files = $state.raw<Item[]>([]);
  let selected = $state<string | null>(null);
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
  function open(input: FileInput, beside = false) {
    const url = typeof input === 'string' ? input : input.name;
    let title = url;
    if (typeof input === 'string') {
      try { title = localName(input); } catch { /* The preview shows the path error. */ }
    }
    // Unique in the whole window: a page's web view is known by its tab's id.
    const at = beside ? undefined : active;
    const id = at && at.input === input ? at.id : `file-${newId()}`;
    const tab: Item = { id, title, url, mode: 'file', input, back: at?.back ?? browser.activeId };
    files = at ? files.map(f => f.id === at.id ? tab : f) : [...files, tab];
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
  // A local page's web view goes with its tab, and with this pane.
  let held = new Set<string>();
  $effect(() => {
    const now = new Set(files.map((f) => f.id));
    for (const id of held) if (!now.has(id)) end(id);
    held = now;
  });
  function end(id: string) {
    localPages.forget(id);
    pageState.driver?.close(id);
  }
  $effect(() => () => { for (const id of held) end(id); });
  return { get files() { return files; }, get active() { return active; }, select, open, close };
}
