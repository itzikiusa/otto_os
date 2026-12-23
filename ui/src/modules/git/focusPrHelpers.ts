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

/** The rows of a partly failed re-read. It says how many repositories could not
 *  be asked, not which: one missing from the answer keeps the rows it had. */
export function keepUnread(shown: FocusPrRow[], next: FocusPrRow[], candidates: Repo[]): FocusPrRow[] {
  const answered = new Set(next.map((r) => r.repo.id));
  const asked = new Set(candidates.map((r) => r.id));
  const kept = shown.filter((r) => asked.has(r.repo.id) && !answered.has(r.repo.id));
  const at = (r: FocusPrRow): string => r.pr.updated_at ?? '';
  return kept.length === 0 ? next : [...next, ...kept].sort((a, b) => (at(b) > at(a) ? 1 : at(b) < at(a) ? -1 : 0));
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
  if (!linked) return 'No repository is linked to a git account — add one in Settings → Git accounts.';
  if (errors >= linked) return `Couldn’t list pull requests for ${plural(linked, 'linked repository', 'linked repositories')}.`;
  const checked = plural(linked - errors, 'linked repository', 'linked repositories');
  const missing = errors ? ` Couldn’t check ${plural(errors, 'other repository', 'other repositories')}.` : '';
  return `No open pull requests${mine ? ' opened by you' : ''} across ${checked}.${missing}`;
}
