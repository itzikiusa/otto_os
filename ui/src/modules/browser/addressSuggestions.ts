// What the address bar offers while the person types: open tabs, bookmarks and
// their own history. Pure, so the order is tested without a view.
import type { BrowserHistoryEntry } from '../../lib/api/types';
import { withoutLogin } from '../../lib/webAddress.ts';

export interface Suggestion {
  kind: 'tab' | 'bookmark' | 'history';
  url: string;
  title: string;
  /** The open tab to switch to. */
  tab?: string;
}

const MAX = 8;
/** `https://www.Example.com/` and `example.com` are one place to a person. */
export function sameAddress(url: string): string {
  return url.trim().replace(/^https?:\/\//i, '').replace(/^www\./i, '').replace(/\/$/, '').toLowerCase();
}
/** Neither shown nor searched: a user name and password in an address. */
const plain = <T extends { url: string; title: string }>(at: T): T => ({ ...at, url: withoutLogin(at.url), title: withoutLogin(at.title) });
const has = (words: string[], ...texts: string[]): boolean => {
  const all = texts.join(' ').toLowerCase();
  return words.every((w) => all.includes(w));
};

export function suggest(
  typed: string,
  tabs: readonly { id: string; url: string; title: string; private?: boolean }[],
  bookmarks: readonly { url: string; title: string }[],
  history: readonly BrowserHistoryEntry[],
  activeTab: string | null,
): Suggestion[] {
  const words = typed.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return [];
  const out: Suggestion[] = [];
  const seen = new Set<string>();
  const add = (s: Suggestion): void => {
    const key = sameAddress(s.url);
    if (seen.has(key) || out.length >= MAX) return;
    seen.add(key);
    out.push(s);
  };
  const known: Suggestion[] = [
    ...bookmarks.map(plain).filter((b) => has(words, b.url, b.title)).map((b): Suggestion => ({ kind: 'bookmark', url: b.url, title: b.title })),
    ...history.map(plain).map((h): Suggestion => ({ kind: 'history', url: h.url, title: h.title })),
  ];
  // An address that starts with what was typed is what they are typing.
  const start = sameAddress(typed);
  const starts = known.filter((s) => sameAddress(s.url).startsWith(start));
  for (const s of starts.slice(0, 3)) add(s);
  for (const t of tabs.map(plain)) if (t.id !== activeTab && !t.private && has(words, t.url, t.title)) add({ kind: 'tab', url: t.url, title: t.title, tab: t.id });
  for (const s of known) add(s);
  return out;
}
