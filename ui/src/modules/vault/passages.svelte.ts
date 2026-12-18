// Lightweight bookmarks for wikilinks. Never retain rendered note DOM.
type Passage = { path: string; index: number; target: string; top: number; offset: number };
class PassageHistory {
  private marks = new Map<string, Passage>();
  pending = $state.raw<Passage | null>(null);
  remember(path: string, host: HTMLElement, link: Element, target: string): void {
    this.marks.set(path, {
      path, target, index: Array.from(host.querySelectorAll('[data-path]')).indexOf(link),
      top: host.scrollTop, offset: link.getBoundingClientRect().top - host.getBoundingClientRect().top,
    });
  }
  keep(paths: string[]): void {
    const keepSet = new Set(paths);
    for (const key of this.marks.keys()) if (!keepSet.has(key)) this.marks.delete(key);
  }
  open(path: string, history = false): void {
    this.pending = history ? this.marks.get(path) ?? null : null;
  }
  reset(): void {
    this.pending = null;
    this.marks.clear();
  }
}
export const passages = new PassageHistory();
