// The system Back (Android, a phone browser's Back) closes the top-most open
// sheet / drawer / menu before it leaves the page. On a touch screen each
// open overlay pushes one history entry with the SAME url — the hash router
// only listens to hashchange, so it never sees it — and Back pops it, closing
// that overlay. A normal close (✕, backdrop, a pick) takes its entry back off;
// one that closed after a navigation leaves a stale entry, which Back skips.
// When an overlay declines to close (returns `false` or resolves `false`, e.g.
// a busy modal or declined unsaved-changes confirm), its history entry is
// re-armed so the next Back press still targets that open overlay cleanly.

export type BackCloseHandler = () => void | boolean | Promise<void | boolean>;

interface Entry {
  close: BackCloseHandler;
  released: boolean;
}

const closers = new Map<number, Entry>();
const live: number[] = [];
/** Opened or re-armed while one of our own Back steps is still in flight: pushed once it lands. */
const queued: number[] = [];
let seq = 0;
let ignore = 0;
let hooked = false;

const here = (): number | undefined => (history.state as { ottoSheet?: number } | null)?.ottoSheet;
const push = (id: number): void => history.pushState({ ...((history.state as object | null) ?? {}), ottoSheet: id }, '', window.location.href);

function rearm(id: number, entry: Entry): void {
  if (entry.released || closers.has(id)) return;
  closers.set(id, entry);
  live.push(id);
  if (ignore > 0) queued.push(id);
  else if (here() !== id) push(id);
}

function onPop(): void {
  if (ignore > 0) {
    const at = here();
    // Our own step landed on another closed overlay's entry: one more.
    if (at !== undefined && !closers.has(at)) history.back();
    else if (--ignore === 0) queued.splice(0).forEach(push);
    return;
  }
  const top = live.at(-1);
  const at = here();
  let rearmedSync = false;
  if (top !== undefined && at !== top) {
    live.pop();
    const entry = closers.get(top);
    closers.delete(top);
    if (entry && !entry.released) {
      const res = entry.close();
      if (res === false) {
        rearmedSync = true;
        rearm(top, entry);
      } else if (res && typeof (res as Promise<unknown>).then === 'function') {
        void (res as Promise<void | boolean>).then((closed) => {
          if (closed !== false || entry.released) return;
          // Defer a task so a nested confirm dialog closing just before this
          // can step back its own history entry first (then `queued` pushes us).
          setTimeout(() => rearm(top, entry), 0);
        });
      }
    }
  }
  // Landed on the entry of an overlay that already closed (a menu whose pick
  // opened this sheet): step over it, so no Back is spent on nothing.
  if (!rearmedSync && at !== undefined && !closers.has(at)) history.back();
}

/** While open, Back calls `close`. Return (or resolve) `false` to decline closing
 *  and re-arm the overlay's history entry for the next Back press. Returns the
 *  release for a normal close (call it on unmount; after Back closed it, it does nothing). */
export function backCloses(close: BackCloseHandler): () => void {
  if (typeof window === 'undefined' || !window.matchMedia?.('(pointer: coarse)').matches) return () => {};
  if (!hooked) {
    hooked = true;
    window.addEventListener('popstate', onPop);
  }
  const id = ++seq;
  const entry: Entry = { close, released: false };
  if (ignore > 0) queued.push(id);
  else push(id);
  live.push(id);
  closers.set(id, entry);
  return () => {
    entry.released = true;
    if (!closers.delete(id)) return;
    const idx = live.indexOf(id);
    if (idx >= 0) live.splice(idx, 1);
    const q = queued.indexOf(id);
    if (q >= 0) queued.splice(q, 1);
    // A task later: a pick that closes the sheet navigates asynchronously
    // (router guards), and stepping back first would undo that navigation.
    else
      setTimeout(() => {
        if (here() !== id) return;
        ignore++;
        history.back();
      }, 0);
  };
}
