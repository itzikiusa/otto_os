// Pure PR-list grouping & candidate filtering helpers for FocusView.svelte.
import { plural } from '../../lib/plural.ts';
import type { PrSummary, Repo } from '../../lib/api/types';

export interface FocusPrRow {
  repo: Repo;
  pr: PrSummary;
}

/** Repos that can answer a PR listing: a recognized forge AND a linked git
 *  account (an unlinked repo only fails with "no git account"). */
export function prCandidateRepos(allRepos: Repo[]): Repo[] {
  return allRepos.filter((r) => !!r.git_account_id && !!(r.provider ?? (r.forge && r.forge !== 'unrecognized' ? r.forge : null)));
}

/** "Opened by me": the daemon's identity match by stable forge id — the
 *  author text is a display name on Bitbucket (G-363). */
export const minePrRows = (rows: FocusPrRow[]): FocusPrRow[] => rows.filter((r) => r.pr.is_mine === true);

/** Group PR rows by forge, preserving insertion order. */
export function groupPrRowsByForge(rows: FocusPrRow[]): [string, FocusPrRow[]][] {
  const groups = new Map<string, FocusPrRow[]>();
  for (const row of rows) {
    const forge = (row.repo.forge as string) ?? 'other';
    const list = groups.get(forge);
    if (list) list.push(row);
    else groups.set(forge, [row]);
  }
  return [...groups.entries()];
}

// Focus's PR rows outlive the view for a minute: reopening Focus re-reads
// nothing inside the window; its Refresh does.
const PR_CACHE_MS = 60_000;
const prCache = { at: 0, key: '', rows: [] as FocusPrRow[], errors: 0, handles: new Set<string>() };
// Linking / unlinking an account or removing a repo changes the candidates — a miss.
const keyOf = (candidates: Repo[]): string => candidates.map((r) => `${r.id}:${r.git_account_id}`).join();
/** The last PR read of these candidate repos when it is under a minute old, else null. */
export const freshPrs = (candidates: Repo[]): typeof prCache | null =>
  Date.now() - prCache.at < PR_CACHE_MS && prCache.key === keyOf(candidates) ? prCache : null;
/** Keep a read — never one where every repo failed (a blip would stick for a minute). */
export function savePrs(candidates: Repo[], rows: FocusPrRow[], errors: number, handles: Set<string>): void {
  if (rows.length === 0 && errors > 0) prCache.at = 0;
  else Object.assign(prCache, { at: Date.now(), key: keyOf(candidates), rows, errors, handles });
}
/** A PR was opened or merged: the next Focus visit reads again. */
export const invalidateFocusPrs = (): void => void (prCache.at = 0);

// A failed lookup cannot establish that a linked repository has no open PRs.
export function emptyPrList(linked: number, errors: number, mine: boolean): string {
  if (!linked) return 'No repository is linked to a git account — add one in Settings → Git Accounts.';
  if (errors >= linked) return `Couldn’t list pull requests for ${plural(linked, 'linked repository', 'linked repositories')}.`;
  const checked = plural(linked - errors, 'linked repository', 'linked repositories');
  const missing = errors ? ` Couldn’t check ${plural(errors, 'other repository', 'other repositories')}.` : '';
  return `No open pull requests${mine ? ' opened by you' : ''} across ${checked}.${missing}`;
}

export type FocusPrFilter = 'all' | 'mine';

/** Stable identity for one PR row in FocusView. */
export const focusPrRowKey = (row: Pick<FocusPrRow, 'repo' | 'pr'>): string =>
  `${row.repo.id}#${row.pr.number}`;

/** True when this PR belongs to a known registered repo with a supported forge provider. */
export function isMappedFocusPr(
  row: FocusPrRow,
  knownRepos?: readonly Pick<Repo, 'id'>[],
): boolean {
  if (!row.repo?.id || !Number.isInteger(row.pr?.number) || row.pr.number <= 0) return false;
  const provider = row.repo.provider ?? (row.repo.forge && row.repo.forge !== 'unrecognized' ? row.repo.forge : null);
  if (!provider) return false;
  if (knownRepos && knownRepos.length > 0 && !knownRepos.some((r) => r.id === row.repo.id)) return false;
  return true;
}

/** Internal Otto route for a mapped pull request from Focus. */
export const focusPrInternalRoute = (row: Pick<FocusPrRow, 'repo' | 'pr'>): string =>
  `git/${row.repo.id}/pr/${row.pr.number}`;

export type FocusPrOpenAction =
  | { kind: 'otto'; route: string }
  | { kind: 'external'; url: string }
  | { kind: 'none' };

/** Decide whether clicking a Focus PR opens inside Otto or falls back externally without a blank pane. */
export function resolveFocusPrAction(
  row: FocusPrRow,
  knownRepos?: readonly Pick<Repo, 'id'>[],
): FocusPrOpenAction {
  if (isMappedFocusPr(row, knownRepos)) {
    return { kind: 'otto', route: focusPrInternalRoute(row) };
  }
  if (row.pr?.url) {
    return { kind: 'external', url: row.pr.url };
  }
  return { kind: 'none' };
}

/** Flatten forge-grouped PR rows into their exact rendered visual order. */
export function orderedFocusPrRows(groups: readonly [string, readonly FocusPrRow[]][]): FocusPrRow[] {
  const out: FocusPrRow[] = [];
  for (const [, rows] of groups) out.push(...rows);
  return out;
}

/** Move keyboard selection up/down (`k`/`j`) through visible PR rows. */
export function stepFocusPrSelection(
  orderedKeys: readonly string[],
  currentKey: string | null,
  delta: 1 | -1,
): string | null {
  if (orderedKeys.length === 0) return null;
  if (currentKey === null) return delta > 0 ? orderedKeys[0] : orderedKeys[orderedKeys.length - 1];
  const idx = orderedKeys.indexOf(currentKey);
  if (idx < 0) return orderedKeys[0];
  return orderedKeys[Math.max(0, Math.min(orderedKeys.length - 1, idx + delta))];
}

/** Keyboard shortcut decoder for FocusView PR navigation (`j`/`k`/arrows/`Enter`). */
export function focusPrKeyAction(e: {
  key: string;
  metaKey?: boolean;
  ctrlKey?: boolean;
  altKey?: boolean;
  target?: EventTarget | null;
}): 'next' | 'prev' | 'open' | null {
  if (e.metaKey || e.ctrlKey || e.altKey) return null;
  const el = e.target && typeof (e.target as { tagName?: unknown }).tagName === 'string'
    ? (e.target as unknown as { tagName: string; isContentEditable?: boolean; closest?: (sel: string) => unknown })
    : null;
  if (el) {
    const tag = el.tagName.toLowerCase();
    if (tag === 'input' || tag === 'textarea' || tag === 'select' || el.isContentEditable) return null;
  }
  if (e.key === 'j' || e.key === 'ArrowDown') return 'next';
  if (e.key === 'k' || e.key === 'ArrowUp') return 'prev';
  if (e.key === 'Enter') {
    // Let other interactive buttons/links (e.g. external link, issue row, filter) handle their own Enter.
    if (el?.closest && el.closest('a, button:not(.fx-pr-title)')) return null;
    return 'open';
  }
  return null;
}

export interface FocusNavState {
  prFilter: FocusPrFilter;
  activeKey: string | null;
  scrollTop: number;
}

let focusNavState: FocusNavState = { prFilter: 'all', activeKey: null, scrollTop: 0 };

/** Remember Focus filter, active PR row, and scroll offset when navigating away. */
export function saveFocusNavState(patch: Partial<FocusNavState>): FocusNavState {
  focusNavState = { ...focusNavState, ...patch };
  return focusNavState;
}

export function readFocusNavState(): FocusNavState {
  return { ...focusNavState };
}

export function resetFocusNavState(): void {
  focusNavState = { prFilter: 'all', activeKey: null, scrollTop: 0 };
}
