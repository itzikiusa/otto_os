// How much of the Git page's repo tab strip can show the branch beside the
// repo name. The name is the tab's identity, the branch is context: when the
// strip has room every tab shows its branch (as it always did); when it would
// overflow, only the ACTIVE tab keeps its branch if that still fits; otherwise
// every tab is name-only (the branch stays in its tooltip + accessible name).
// Measured from the real strip (GitTabs.svelte, ResizeObserver), never a fixed
// repo count. Pure so unit/repoTabFit.test.ts runs it under node --test.

export type BranchMode = 'all' | 'active' | 'none';

export interface TabMeasure {
  /** The tab's width with its branch shown (px, incl. its share of the gap). */
  full: number;
  /** What hiding the branch saves (its chip + the gap before it); 0 = none. */
  branch: number;
}

/** `available`: the width the tab row may use. `active`: index or -1. */
export function branchMode(tabs: readonly TabMeasure[], available: number, active: number): BranchMode {
  const full = tabs.reduce((sum, t) => sum + t.full, 0);
  if (full <= available + 0.5) return 'all';
  const bare = full - tabs.reduce((sum, t) => sum + t.branch, 0);
  const activeBranch = active >= 0 && active < tabs.length ? tabs[active].branch : 0;
  if (activeBranch > 0 && bare + activeBranch <= available + 0.5) return 'active';
  return 'none';
}

/** A tab's accessible name / tooltip: "repo — branch" (the branch may be hidden). */
export function repoTabLabel(name: string, branch: string | null): string {
  return branch ? `${name} — ${branch}` : name;
}

export interface RepoTabMenuItem {
  label?: string;
  icon?: string;
  hint?: string;
  separator?: boolean;
  action?: () => void;
}

export interface TabFitInput {
  id: string;
  name: string;
  branch: string | null;
  dirty: boolean;
}

export interface TabFitResult {
  overflowIds: string[];
  branches: BranchMode;
  focusIconOnly: boolean;
  activeMin: number;
  tabsRoom: number;
  floor: number;
  want: number;
}

const GAP = 2;
const TAB_SHRUNK = 86;
const MIN_TAB = 64;
const MORE_W = 36;
const ADD_BTN_W = 28;
const FOCUS_WORD_W = 48;
const FOCUS_ICON_W = 31;

let measureCtx: CanvasRenderingContext2D | null | undefined;
let uiFont = '500 12px -apple-system, BlinkMacSystemFont, sans-serif';
let monoFont = '400 11px ui-monospace, SFMono-Regular, Menlo, monospace';
const textWidthCache = new Map<string, number>();

export function syncTabMeasureFonts(el: HTMLElement): void {
  const cs = getComputedStyle(el);
  const fam = cs.fontFamily || '-apple-system, BlinkMacSystemFont, sans-serif';
  const fs = cs.getPropertyValue('--fs-s').trim() || cs.fontSize || '12px';
  const nextUi = `500 ${fs} ${fam}`;
  const monoFam = cs.getPropertyValue('--font-mono').trim() || 'ui-monospace, SFMono-Regular, Menlo, monospace';
  const nextMono = `400 11px ${monoFam}`;
  if (nextUi !== uiFont || nextMono !== monoFont) {
    uiFont = nextUi;
    monoFont = nextMono;
    textWidthCache.clear();
  }
}

function measureTextW(text: string, font: string, fallbackCharW: number): number {
  if (!text) return 0;
  const key = `${font}\0${text}`;
  const cached = textWidthCache.get(key);
  if (cached !== undefined) return cached;
  if (measureCtx === undefined && typeof document !== 'undefined') {
    try { measureCtx = document.createElement('canvas').getContext('2d'); } catch { measureCtx = null; }
  }
  const w = measureCtx
    ? ((measureCtx.font = font), Math.ceil(measureCtx.measureText(text).width))
    : Math.ceil(text.length * fallbackCharW);
  if (textWidthCache.size > 512) textWidthCache.clear();
  textWidthCache.set(key, w);
  return w;
}

/** Pure JS overflow + branch-chip calculation from cached canvas text widths
 *  and ResizeObserver container rects (zero forced DOM reflows / flushSync). */
export function computeTabFit(opts: {
  tabs: readonly TabFitInput[];
  activeId: string | null;
  embedded: boolean;
  hasFocusBtn: boolean;
  stripWidth: number;
}): TabFitResult {
  const { tabs, activeId, embedded, hasFocusBtn, stripWidth } = opts;
  const tabChrome = embedded ? 38 : 42;
  const changedW = measureTextW('changed', monoFont, 6.5) + 6;
  const active = activeId ? tabs.findIndex((r) => r.id === activeId) : -1;
  const keep = active >= 0 ? active : 0;

  const measures = tabs.map((r, i) => {
    const nameW = measureTextW(r.name, uiFont, 7);
    // Keep a useful branch prefix when several long refs share the row.
    // Flex shows the rest when space permits and the tooltip has the full ref.
    const branchW = r.branch ? 12 + 2 + measureTextW(r.branch.slice(0, 24), monoFont, 6.5) + 6 : 0;
    const dirtyW = r.dirty && i !== active ? changedW : 0;
    return { full: tabChrome + nameW + branchW + dirtyW + GAP, branch: branchW, nameW };
  });

  const keepName = measures[keep]?.nameW ?? 0;
  const wordW = hasFocusBtn ? FOCUS_WORD_W : 0;
  const chrome = (hasFocusBtn ? FOCUS_ICON_W + FOCUS_WORD_W + GAP : 0) + ADD_BTN_W + GAP + 8;
  // Match the CSS minimum even for short names. Reserve the active tab's
  // identity first, then allow inactive tabs to elide before overflowing.
  const activeMin = tabs.length ? Math.max(MIN_TAB, tabChrome + Math.min(keepName, 80) + GAP) : 0;
  const shrunk = measures.map((m, i) => i === keep ? activeMin : Math.max(MIN_TAB + GAP, Math.min(m.full - m.branch, TAB_SHRUNK)));
  let room = stripWidth > 0 ? stripWidth - chrome : Infinity;
  const more = tabs.length > 1 ? MORE_W + GAP : 0;
  const focusIconOnly = hasFocusBtn && tabs.length > 0 && room < activeMin + more;
  if (focusIconOnly) room += wordW;
  const shown = tabs.map(() => true);
  let tabsRoom = room;
  if (shrunk.reduce((a, b) => a + b, 0) > room) {
    tabsRoom = room - more;
    let used = activeMin;
    shown.fill(false);
    if (tabs.length > 0) shown[keep] = true;
    for (let i = 0; i < tabs.length && used < tabsRoom; i++) {
      if (i === keep) continue;
      if (used + shrunk[i] <= tabsRoom || used + MIN_TAB + GAP <= tabsRoom) {
        shown[i] = true;
        used += shrunk[i];
      }
    }
  }
  const overflowIds = tabs.filter((_, i) => !shown[i]).map((r) => r.id);
  const vis = measures.filter((_, i) => shown[i]);
  const visFull = vis.reduce((a, m) => a + m.full, 0);
  const activeVisIdx = active >= 0 && shown[active] ? shown.slice(0, active).filter(Boolean).length : -1;
  const branches: BranchMode = visFull <= tabsRoom + 0.5 ? 'all' : branchMode(vis, tabsRoom, activeVisIdx);
  const base = chrome - (focusIconOnly ? wordW : 0) + (overflowIds.length > 0 ? more : 0);
  const visShrunk = shrunk.reduce((a, w, i) => a + (shown[i] ? w : 0), 0);
  const floor = Math.round(base + Math.max(activeMin, Math.min(tabsRoom, visShrunk)));
  const want = Math.round(base + visFull);
  return { overflowIds, branches, focusIconOnly, activeMin, tabsRoom, floor, want };
}

/** Build the Git repo tab context menu: Move left/right + Close tab / others / to the right / all + Reopen closed tab. */
export function buildRepoTabMenu(
  openRepoIds: readonly string[],
  id: string,
  rtl: boolean,
  actions: {
    move: (dir: 1 | -1) => void;
    close: (ids: readonly string[]) => void;
    reopen?: { label?: string; action: () => void } | null;
  },
): RepoTabMenuItem[] {
  const i = openRepoIds.indexOf(id);
  const canBack = i > 0;
  const canFwd = i >= 0 && i < openRepoIds.length - 1;
  const leftOk = rtl ? canFwd : canBack;
  const rightOk = rtl ? canBack : canFwd;
  const others = openRepoIds.filter((x) => x !== id);
  const toRight = i >= 0 ? openRepoIds.slice(i + 1) : [];
  return [
    ...(leftOk ? [{ label: 'Move left', hint: '⌥⇧←', action: () => actions.move(rtl ? 1 : -1) }] : []),
    ...(rightOk ? [{ label: 'Move right', hint: '⌥⇧→', action: () => actions.move(rtl ? -1 : 1) }] : []),
    ...(leftOk || rightOk ? [{ separator: true }] : []),
    { label: 'Close tab', icon: 'x', action: () => actions.close([id]) },
    ...(others.length > 0 ? [{ label: 'Close others', icon: 'x', action: () => actions.close(others) }] : []),
    ...(toRight.length > 0 ? [{ label: 'Close to the right', icon: 'x', action: () => actions.close(toRight) }] : []),
    ...(openRepoIds.length > 1 ? [{ label: 'Close all', icon: 'x', action: () => actions.close([...openRepoIds]) }] : []),
    ...(actions.reopen
      ? [
          { separator: true },
          { label: actions.reopen.label ?? 'Reopen closed tab', icon: 'undo', hint: '⌘⇧T', action: actions.reopen.action },
        ]
      : []),
  ];
}
