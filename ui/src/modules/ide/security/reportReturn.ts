import { tick } from 'svelte';

import type { SecurityScanSummary } from '../../../lib/api/types';
import type { SecurityComparisonFilter, SecurityFindingGroupModel } from './securityViewModel';

export const GROUP_PAGE_SIZE = 100;
export const OCC_PAGE_SIZE = 50;

interface QuickFilters {
  fixAvailableOnly: boolean;
  hasCveOnly: boolean;
  comparisonFilter: SecurityComparisonFilter;
}

interface Bookmark {
  filters?: QuickFilters;
  projectId: string;
  reportId: string;
  fingerprint: string;
}

// One handoff between consecutive report views. Never retain a report, source
// text, or an action to repeat when the user returns.
let pending: Bookmark | undefined;

// Track focus before the desktop controls disappear. WebKit can still blur
// the toolbar as the phone chrome mounts, so hand off after that update.
export function focusCollapsedControl(phone: boolean): (() => void) | undefined {
  const from = document.activeElement;
  if (!phone || !from?.matches('[data-report-control], [data-report-back]')) return;
  const header = from.closest('header');
  const frame = requestAnimationFrame(() => {
    if (!header?.isConnected || (document.activeElement !== from && document.activeElement !== document.body)) return;
    // Back stays in the compact header. Only toolbar actions move into More.
    const selector = from.matches('[data-report-back]') ? '[data-report-back]' : '.ph-more';
    header.querySelector<HTMLButtonElement>(selector)?.focus({ preventScroll: true });
  });
  return () => cancelAnimationFrame(frame);
}

// The header stays put while the report scrolls, so a panel opened from it
// mounts above the findings on screen. Bring it to the reader. Call this only
// for the user's own click, never for a panel restored with the page: that
// would fight the scroll position ReportReturn restores. A panel that failed to
// render shows its error under the same marker (SecurityPanelBoundary), which
// can land a frame later, so wait a few frames for whichever one appears.
export async function revealPanel(page: HTMLElement | undefined, panel: 'settings' | 'routes'): Promise<void> {
  await tick();
  for (let frame = 0; page?.isConnected && frame < 10; frame += 1) {
    const target = page.querySelector(`[data-security-panel="${panel}"]`);
    if (target instanceof HTMLElement) { scrollToTop(target); return; }
    await new Promise(resolve => requestAnimationFrame(resolve));
  }
}

// Scroll only the panel's own scroller. `scrollIntoView` also scrolls every
// ancestor, the app shell included, and that pushes the page header (and the
// button that opened the panel) out of the window.
function scrollToTop(target: HTMLElement): void {
  let scroller = target.parentElement;
  while (scroller && !/(auto|scroll)/.test(getComputedStyle(scroller).overflowY)) scroller = scroller.parentElement;
  if (!scroller) return;
  const margin = parseFloat(getComputedStyle(target).scrollMarginBlockStart) || 0;
  const top = target.getBoundingClientRect().top - scroller.getBoundingClientRect().top + scroller.scrollTop - margin;
  scroller.scrollTo({ top: Math.max(0, top) });
}

/** The detail line for a panel that threw while rendering: what to do, then the cause's first line. */
export function panelFailureText(error: unknown): string {
  const cause = (error instanceof Error ? error.message : String(error ?? '')).split('\n')[0].trim();
  return `Retry, or reload Otto if it happens again.${cause ? ` (${cause})` : ''}`;
}

/**
 * The header's Settings button. It is pressed only while the panel is open, and
 * it is disabled only while there are no settings to edit yet, with the reason
 * in its tooltip. A running action does not disable it: the panel disables its
 * own controls meanwhile, and opening it changes nothing.
 */
export function settingsButton(open: boolean, loaded: boolean): { disabled: boolean; expanded: boolean; title: string } {
  return loaded
    ? { disabled: false, expanded: open, title: open ? 'Hide scan settings' : 'Show scan settings' }
    : { disabled: true, expanded: false, title: 'Scan settings load with the project’s security reports' };
}

export class ReportReturn {
  private readonly projectId: string;
  private readonly current: () => SecurityScanSummary | undefined;
  private request: Bookmark | undefined;
  private target?: { key: string; fingerprint: string; limit: number };
  private entry?: HTMLButtonElement;

  private readonly filters?: () => QuickFilters;

  constructor(projectId: string, current: () => SecurityScanSummary | undefined, filters?: () => QuickFilters) {
    this.filters = filters;
    this.projectId = projectId;
    this.current = current;
    this.request = pending?.projectId === projectId ? pending : undefined;
    pending = undefined;
  }

  // A plain entry removes the IDE toolbar button which used to own focus.
  // Start at the report header only if nothing else claimed it. A return
  // bookmark will position the user at the original occurrence instead.
  focusEntry = (node: HTMLButtonElement): { destroy(): void } => {
    this.entry = node;
    this.focus(node);
    return {
      destroy: () => {
        if (this.entry === node) this.entry = undefined;
      },
    };
  };

  private focus(node: HTMLButtonElement): void {
    if (node.isConnected === false) return;
    const doc = node.ownerDocument;
    // WebKit may focus the shell. On a warm Chromium entry the previous
    // toolbar can still own focus until the hidden workbench is laid out.
    const focused = doc.activeElement;
    if (this.request || this.target || doc.location.hash !== '#/ide/security' ||
        (focused !== doc.body && focused !== node.closest('#app-content') &&
          !node.closest('.ide-page')?.querySelector(':scope > .ide-workbench-shell[aria-hidden="true"]')?.contains(focused)) ||
        node.closest('[inert], [aria-hidden="true"]') ||
        !node.getClientRects().length) return;
    node.focus({ preventScroll: true });
  }

  // Keep quick filters for this return only. A new project, a different
  // selected report or a later ordinary entry must start independently.
  filtersFor(reportId: string) {
    return this.request?.reportId === reportId ? this.request.filters : undefined;
  }

  remember(fingerprint: string): () => void {
    const scan = this.current();
    if (scan?.status === 'completed') {
      const bookmark = { projectId: this.projectId, reportId: scan.id, fingerprint, filters: this.filters?.() };
      const previous = pending;
      pending = bookmark;
      return () => { if (pending === bookmark) pending = previous; };
    }
    return () => {};
  }

  // Resolve against the filtered, sorted view before the keyed groups mount.
  // Consume even a missing match so later filter changes cannot steal focus.
  restore(groups: () => SecurityFindingGroupModel[]): number | undefined {
    const request = this.request;
    this.request = undefined;
    if (!request) return;
    const scan = this.current();
    if (scan?.id === request.reportId && scan.status === 'completed') {
      for (const [index, group] of groups().entries()) {
        const at = group.findings.findIndex(f => f.fingerprint === request.fingerprint);
        if (at === -1) continue;
        this.target = {
          key: group.key,
          fingerprint: request.fingerprint,
          limit: (Math.floor(at / OCC_PAGE_SIZE) + 1) * OCC_PAGE_SIZE,
        };
        return (Math.floor(index / GROUP_PAGE_SIZE) + 1) * GROUP_PAGE_SIZE;
      }
    }
    if (this.entry) this.focus(this.entry);
  }

  take(key: string) {
    if (this.target?.key !== key) return;
    const target = this.target;
    this.target = undefined;
    return target;
  }
}

// The two boolean filters belong to the page. Comparison refers to one
// report only. Never carry an expired bookmark over to a fallback report.
export function reportQuickFilters(returnTo: ReportReturn, initialId: string) {
  const saved = returnTo.filtersFor(initialId);
  const defaults: QuickFilters = { fixAvailableOnly: false, hasCveOnly: false, comparisonFilter: 'all' };
  let current = initialId;
  return {
    initial: saved ?? defaults,
    change(reportId: string, filters: QuickFilters) {
      if (current === reportId) return;
      current = reportId;
      if (saved && returnTo.filtersFor(initialId)) Object.assign(filters, defaults);
      else filters.comparisonFilter = 'all';
    },
  };
}
