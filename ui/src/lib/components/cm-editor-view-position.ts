// Bounded 300-entry `sessionStorage` cursor/scroll position persistence for
// `CodeEditor`. Kept free of `@codemirror/*` imports so lightweight IDE shell
// modules (e.g. `ideTaskFiles.ts`) can read saved positions without pulling
// CodeMirror into the initial `IdeRoute` bundle.

import { IDE_CURSOR_POS_KEY, isSecretIdePath } from './cm-ide-drafts.ts';
import { safeJsonParse } from '../safeJson.ts';

export const MAX_IDE_VIEW_POSITIONS = 300;
const keptViewPositions = new Map<string, { anchor: number; head: number; scrollTop: number }>();
let hydratedSessionPositions = false;
let cursorPersistTimer: ReturnType<typeof setTimeout> | null = null;

function viewPosKey(rootPath: string, filePath: string): string {
  const normRoot = (rootPath ?? '').replace(/\\/g, '/').replace(/\/+$/, '');
  const normFile = filePath.split('?')[0].replace(/\\/g, '/');
  return `${normRoot}::${normFile}`;
}

function defaultSessionStore(): Storage | null {
  try {
    return typeof sessionStorage !== 'undefined' ? sessionStorage : null;
  } catch {
    return null;
  }
}

function ensureSessionPositionsLoaded(storage?: Storage | null): void {
  if (hydratedSessionPositions && !storage) return;
  const store = storage ?? defaultSessionStore();
  if (!storage) hydratedSessionPositions = true;
  if (!store) return;
  try {
    const raw = store.getItem(IDE_CURSOR_POS_KEY);
    if (!raw) return;
    const parsed = safeJsonParse<
      | Array<[string, [number, number, number]]>
      | Record<string, { anchor?: number; head?: number; scrollTop?: number }>
      | null
    >(raw, null);
    if (Array.isArray(parsed)) {
      for (const entry of parsed) {
        if (!Array.isArray(entry) || typeof entry[0] !== 'string' || !Array.isArray(entry[1])) continue;
        const [a, h, s] = entry[1];
        if (!keptViewPositions.has(entry[0])) {
          keptViewPositions.set(entry[0], {
            anchor: Math.max(0, Number(a) || 0),
            head: Math.max(0, Number(h) || 0),
            scrollTop: Math.max(0, Number(s) || 0),
          });
        }
      }
    } else if (parsed && typeof parsed === 'object') {
      for (const [k, v] of Object.entries(parsed)) {
        if (v && typeof v === 'object' && !keptViewPositions.has(k)) {
          keptViewPositions.set(k, {
            anchor: Math.max(0, Number(v.anchor) || 0),
            head: Math.max(0, Number(v.head) || 0),
            scrollTop: Math.max(0, Number(v.scrollTop) || 0),
          });
        }
      }
    }
  } catch {
    /* ignore malformed sessionStorage */
  }
}

function flushSessionPositions(storage?: Storage | null): void {
  const store = storage ?? defaultSessionStore();
  if (!store) return;
  try {
    const compact: Array<[string, [number, number, number]]> = [];
    for (const [k, v] of keptViewPositions) {
      compact.push([k, [v.anchor, v.head, Math.round(v.scrollTop)]]);
    }
    store.setItem(IDE_CURSOR_POS_KEY, JSON.stringify(compact));
  } catch {
    /* ignore quota errors */
  }
}

export function saveIdeViewPosition(
  rootPath: string,
  filePath: string,
  pos: { anchor: number; head: number; scrollTop: number },
  opts?: { immediate?: boolean; storage?: Storage | null },
): void {
  if (!filePath || filePath.startsWith('untitled:') || isSecretIdePath(filePath)) return;
  ensureSessionPositionsLoaded(opts?.storage);
  const key = viewPosKey(rootPath, filePath);
  keptViewPositions.delete(key);
  keptViewPositions.set(key, {
    anchor: Math.max(0, Math.trunc(pos.anchor || 0)),
    head: Math.max(0, Math.trunc(pos.head || 0)),
    scrollTop: Math.max(0, pos.scrollTop || 0),
  });
  while (keptViewPositions.size > MAX_IDE_VIEW_POSITIONS) {
    const oldest = keptViewPositions.keys().next().value;
    if (oldest === undefined) break;
    keptViewPositions.delete(oldest);
  }
  if (opts?.storage || opts?.immediate) {
    if (cursorPersistTimer !== null) {
      clearTimeout(cursorPersistTimer);
      cursorPersistTimer = null;
    }
    flushSessionPositions(opts?.storage);
    return;
  }
  if (cursorPersistTimer === null) {
    cursorPersistTimer = setTimeout(() => {
      cursorPersistTimer = null;
      flushSessionPositions();
    }, 180);
  }
}

export function getIdeViewPosition(
  rootPath: string,
  filePath: string,
  storage?: Storage | null,
): { anchor: number; head: number; scrollTop: number } | null {
  if (!filePath || filePath.startsWith('untitled:') || isSecretIdePath(filePath)) return null;
  ensureSessionPositionsLoaded(storage);
  const key = viewPosKey(rootPath, filePath);
  const hit = keptViewPositions.get(key);
  if (!hit) return null;
  keptViewPositions.delete(key);
  keptViewPositions.set(key, hit);
  return { ...hit };
}

export function clearIdeViewPositions(storage?: Storage | null): void {
  if (cursorPersistTimer !== null) {
    clearTimeout(cursorPersistTimer);
    cursorPersistTimer = null;
  }
  keptViewPositions.clear();
  const store = storage ?? defaultSessionStore();
  try {
    store?.removeItem(IDE_CURSOR_POS_KEY);
  } catch {
    /* ignore */
  }
}

if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
  window.addEventListener('otto:ide-storage-cleared', () => {
    keptViewPositions.clear();
  });
}
