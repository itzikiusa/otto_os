// Browsers without scroll anchoring, and lists with virtual rows or explicit
// paging, need a reference that survives more than the next DOM update. Store
// only a row key and coordinates, never text, a live Range or a detached tree.
export interface ReadingAnchor {
  attribute: 'data-rt-msg' | 'data-turn-id' | 'data-rt-work';
  id: string;
  rowTop: number;
  line?: { path: number[]; offset: number | null; top: number };
}

function nodePath(row: HTMLElement, child: Node): number[] {
  const path: number[] = [];
  for (let node = child; node !== row && node.parentNode; node = node.parentNode) {
    path.push(Array.prototype.indexOf.call(node.parentNode.childNodes, node));
  }
  return path.reverse();
}

function lineTop(node: Node, offset: number): number | null {
  if (node.nodeType !== Node.TEXT_NODE || offset >= (node.nodeValue?.length ?? 0)) return null;
  const range = document.createRange();
  range.setStart(node, offset);
  range.setEnd(node, offset + 1);
  const rect = range.getBoundingClientRect();
  return rect.height > 0 ? rect.top : null;
}

/** Probe the first visible line without measuring all mounted Markdown trees.
 *  WebKit exposes the older Range API. A fold or image may have no text. */
export function captureReadingAnchor(el: HTMLElement): ReadingAnchor | null {
  if (!el.isConnected || !el.clientHeight) return null;
  const box = el.getBoundingClientRect();
  const x = box.left + box.width / 2;
  for (const dy of [8, 28, 56, 96]) {
    if (dy >= box.height) break;
    const y = box.top + dy;
    const hit = document.elementFromPoint(x, y);
    const row = hit?.closest<HTMLElement>('[data-rt-msg],[data-turn-id],[data-rt-work]');
    if (!row || !el.contains(row)) continue;
    const attribute = row.hasAttribute('data-rt-msg') ? 'data-rt-msg' : row.hasAttribute('data-turn-id') ? 'data-turn-id' : 'data-rt-work';
    const anchor: ReadingAnchor = { attribute, id: row.getAttribute(attribute)!, rowTop: row.getBoundingClientRect().top - box.top };
    // A code block's sticky toolbar covers the first source line. A caret
    // there points at a moving button, which restores to the top of the
    // block. Anchor the numbered line underneath instead.
    const code = hit?.closest('.code-head')
      ? document.elementsFromPoint(x, y).find(e => e.classList.contains('cl'))
      : hit?.closest('.cl');
    if (code && row.contains(code)) {
      anchor.line = { path: nodePath(row, code), offset: null, top: code.getBoundingClientRect().top - box.top };
      return anchor;
    }
    const pos = document.caretPositionFromPoint?.(x, y);
    const range = pos ? null : document.caretRangeFromPoint?.(x, y);
    const text = pos?.offsetNode ?? range?.startContainer;
    if (!text || !row.contains(text)) return anchor;
    const offset = Math.max(0, Math.min(pos?.offset ?? range?.startOffset ?? 0, (text.nodeValue?.length ?? 0) - 1));
    const top = lineTop(text, offset);
    if (top === null || Math.abs(top - y) > 36) return anchor;
    anchor.line = { path: nodePath(row, text), offset, top: top - box.top };
    return anchor;
  }
  return null;
}

// WebKit may otherwise keep a tall saved row at its 120px placeholder,
// clamping scrollTop before the source line has any physical position.
export function revealReadingAnchor(el: HTMLElement, anchor: ReadingAnchor): () => void {
  const row = el.querySelector<HTMLElement>(`[${anchor.attribute}="${CSS.escape(anchor.id)}"]`);
  if (!row) return () => {};
  const previous = row.style.contentVisibility;
  row.style.contentVisibility = 'visible';
  return () => { row.style.contentVisibility = previous; };
}

/** Restore a character, even in a single long, wrapped paragraph. Fall back to
 *  the row when Markdown highlighting or a work fold has replaced the text. */
export function restoreReadingAnchor(el: HTMLElement, anchor: ReadingAnchor | null): boolean {
  if (!anchor || !el.isConnected || !el.clientHeight) return false;
  const row = el.querySelector<HTMLElement>(`[${anchor.attribute}="${CSS.escape(anchor.id)}"]`);
  if (!row) return false;
  const origin = el.getBoundingClientRect().top;
  let delta = row.getBoundingClientRect().top - origin - anchor.rowTop;
  if (anchor.line) {
    let node: Node | undefined = row;
    for (const index of anchor.line.path) node = node?.childNodes[index];
    const top = anchor.line.offset === null
      ? (node instanceof Element && node.classList.contains('cl') ? node.getBoundingClientRect().top : null)
      : node && lineTop(node, anchor.line.offset);
    if (top != null) delta = top - origin - anchor.line.top;
  }
  // A newly folded page can shrink below the previous offset. Reapplying
  // an impossible position during every resize wakes WebKit's observer again.
  if (Math.abs(delta) >= 0.5) {
    const top = el.scrollTop;
    const target = Math.max(0, Math.min(el.scrollHeight - el.clientHeight, top + delta));
    if (Math.abs(target - top) >= 0.5) el.scrollTop = target;
  }
  return true;
}
