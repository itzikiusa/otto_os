// Help → guide markdown → sanitized HTML for {@html}.
//
// The app's GFM renderer (marked + the allowlist sanitizer, lib/md.ts) does the
// parsing and the scrubbing; this pass only reshapes the SAFE output:
//   • key combos become <kbd> chips — every code span in the first column of a
//     "Keys" table, and any short code span in prose that starts with a
//     modifier (`⌘K` → [⌘][K]);
//   • tables get a scroll wrapper (no horizontal page scroll on a phone);
//   • external links open outside the app; in-app `#/…` links stay as they are
//     (the hash router takes them — `[Git](#/walkthroughs/git)` opens a guide).
// Browser-only (DOMParser); the pure parts live in ./guide.ts.

import { renderMarkdownGfm } from '../../lib/md';
import { isKeyCombo, splitChord } from './guide';

function chips(doc: Document, text: string): HTMLElement {
  const wrap = doc.createElement('span');
  wrap.className = 'keys';
  for (const part of splitChord(text)) {
    const k = doc.createElement('kbd');
    k.textContent = part;
    wrap.appendChild(k);
  }
  return wrap;
}

export function renderGuideHtml(markdown: string, available?: ReadonlySet<string>): string {
  const safe = renderMarkdownGfm(markdown);
  const doc = new DOMParser().parseFromString(`<body>${safe}</body>`, 'text/html');
  const body = doc.body;

  for (const table of Array.from(body.querySelectorAll('table'))) {
    const head = table.querySelector('th')?.textContent?.trim().toLowerCase() ?? '';
    if (head === 'keys' || head === 'key' || head === 'shortcut') {
      table.classList.add('keys-table');
      for (const row of Array.from(table.querySelectorAll('tbody tr'))) {
        const cell = row.querySelector('td');
        if (!cell) continue;
        for (const code of Array.from(cell.querySelectorAll('code'))) code.replaceWith(chips(doc, code.textContent ?? ''));
      }
    }
    const wrap = doc.createElement('div');
    wrap.className = 'table-wrap';
    wrap.setAttribute('tabindex', '0');
    wrap.setAttribute('role', 'region');
    let headingText = '';
    for (let prev = table.previousElementSibling; prev; prev = prev.previousElementSibling) {
      if (/^H[1-6]$/.test(prev.tagName)) {
        headingText = prev.textContent?.trim() ?? '';
        break;
      }
    }
    wrap.setAttribute('aria-label', headingText ? `${headingText} table` : 'Reference table');
    table.replaceWith(wrap);
    wrap.appendChild(table);
  }

  for (const code of Array.from(body.querySelectorAll('code'))) {
    if (code.closest('pre')) continue;
    const t = code.textContent ?? '';
    if (isKeyCombo(t)) code.replaceWith(chips(doc, t));
  }

  for (const a of Array.from(body.querySelectorAll('a[href]'))) {
    const href = a.getAttribute('href') ?? '';
    if (available && href.startsWith('#/walkthroughs/') && !available.has(href.slice('#/walkthroughs/'.length))) {
      // Keep inline prose readable, and remove unavailable entries from Related.
      const li = a.parentElement;
      if (li?.tagName === 'LI' && li.childNodes.length === 1) li.remove();
      else a.replaceWith(...Array.from(a.childNodes));
      continue;
    }
    if (/^https?:/i.test(href)) {
      a.setAttribute('target', '_blank');
      a.setAttribute('rel', 'noopener noreferrer');
    }
  }
  return body.innerHTML;
}

/** Keep layout reads with the lazy article code. The list can be searched
 * before this module loads, but body hits require the article itself. */
export type Reading = { id: string; query: string; top: number; anchor: number; offset: number };
const blocks = (pane: HTMLElement) =>
  Array.from(pane.querySelectorAll<HTMLElement>('.guide-body :is(h2,h3,h4,p,li,pre,table)'));

export function saveReading(pane: HTMLElement, id: string, query: string) {
  const top = pane.getBoundingClientRect().top;
  const items = blocks(pane);
  const anchor = items.findIndex(el => el.getBoundingClientRect().bottom > top);
  const offset = anchor < 0 ? 0 : items[anchor].getBoundingClientRect().top - top;
  const reading: Reading = { id, query, top: pane.scrollTop, anchor, offset };
  try {
    history.replaceState({ ...history.state, ottoGuide: reading }, '');
  } catch {
    // A webview with unavailable history must still open the module.
  }
}

export function restoreReading(pane: HTMLElement, saved: Reading) {
  const anchor = blocks(pane)[saved.anchor];
  pane.scrollTop = anchor
    ? pane.scrollTop + anchor.getBoundingClientRect().top - pane.getBoundingClientRect().top - saved.offset
    : saved.top;
}

/** Find literal text across inline links, emphasis and code. Never change the
 * sanitized article HTML or scroll the navigator behind the detail pane. */
export function revealMatch(pane: HTMLElement, query: string) {
  const items = blocks(pane);
  const words = query.trim().toLowerCase().split(/\s+/);
  const text = items.map(el => el.textContent?.toLowerCase().replace(/\s+/g, ' ') ?? '');
  const phrase = words.join(' ');
  let index = text.findIndex(line => line.includes(phrase));
  if (index < 0) index = text.findIndex(line => words.every(word => line.includes(word)));
  const item = items[index];
  if (!item) return;
  item.setAttribute('data-guide-match', '');
  const box = item.getBoundingClientRect();
  const space = pane.clientHeight - box.height;
  pane.scrollTop += box.top - pane.getBoundingClientRect().top - Math.max(8, space / 3);
}
