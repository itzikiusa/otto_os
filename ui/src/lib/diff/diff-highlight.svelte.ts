// Deferred syntax highlighting for windowed diff and blame views. A row paints
// escaped text immediately; the line is queued and tokenized in rAF slices of
// at most SLICE_MS, then ONLY the affected file scopes bump their version so
// highlighting file B never invalidates mounted rows of file A.
import { SvelteMap } from 'svelte/reactivity';
import { canHighlight, escapeHtml, highlightLine, peekHighlight } from '../hl';

export const HL_MAX_LINE = 500;
const SLICE_MS = 6;
const QUEUE_MAX = 3_000;

export class DeferredHighlighter {
  version = $state(0);
  #versions = new SvelteMap<string, number>();
  #queue = new Map<string, [string, string, Set<string | null>]>();
  #frame = 0;

  html(content: string, lang: string | null, scope?: string): string {
    if (scope !== undefined) void this.#versions.get(scope);
    else void this.version;
    if (!canHighlight(lang) || content.length > HL_MAX_LINE) return escapeHtml(content);
    const hit = peekHighlight(content, lang);
    if (hit !== undefined) return hit;
    this.#enqueue(content, lang, scope ?? null);
    return escapeHtml(content);
  }

  clear(): void {
    this.#queue.clear();
    this.#versions.clear();
    if (this.#frame) cancelAnimationFrame(this.#frame);
    this.#frame = 0;
  }

  #enqueue(content: string, lang: string, scope: string | null): void {
    const key = `${lang} ${content}`;
    const existing = this.#queue.get(key);
    if (existing) {
      existing[2].add(scope);
      return;
    }
    if (this.#queue.size >= QUEUE_MAX) {
      const oldest = this.#queue.keys().next().value;
      if (oldest !== undefined) this.#queue.delete(oldest);
    }
    this.#queue.set(key, [content, lang, new Set([scope])]);
    if (!this.#frame) this.#frame = requestAnimationFrame(() => this.#drain());
  }

  #drain(): void {
    this.#frame = 0;
    const t0 = performance.now();
    let did = 0;
    let bumpGlobal = false;
    const touchedScopes = new Set<string>();
    for (const [key, [content, lang, scopes]] of this.#queue) {
      this.#queue.delete(key);
      highlightLine(content, lang);
      for (const sc of scopes) {
        if (sc === null) bumpGlobal = true;
        else touchedScopes.add(sc);
      }
      did++;
      if ((did & 15) === 0 && performance.now() - t0 > SLICE_MS) break;
    }
    if (did > 0) {
      if (bumpGlobal) this.version++;
      for (const sc of touchedScopes) this.#versions.set(sc, (this.#versions.get(sc) ?? 0) + 1);
    }
    if (this.#queue.size > 0) this.#frame = requestAnimationFrame(() => this.#drain());
  }
}
