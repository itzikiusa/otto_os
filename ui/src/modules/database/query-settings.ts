// The query editor's "Query settings" gear: row limit, statement timeout and
// masking for the active tab, as ONE menu (they used to be three always-visible
// controls on the toolbar). QueryEditor shows a dot on the gear while any value
// is not the default, and keeps a "Masked" chip — a safety state is never only
// a dot.
import { confirmer } from '../../lib/confirm.svelte';
import type { MenuItem } from '../../lib/contextmenu.svelte';
import { unpersistEditorState } from '../../lib/editor-history';
import { database, DEFAULT_ROW_LIMIT, ROW_LIMIT_ALL, TAB_HISTORY_PREFIX } from '../../lib/stores/database.svelte';
import { runSafety } from '../../lib/stores/database/runSafety.svelte';
import type { QueryTab } from '../../lib/stores/database/model';
import { toasts } from '../../lib/toast.svelte';
import { pollWhileVisible, type Poller } from '../../lib/poll';
import { router } from '../../lib/router.svelte';

// The editor's run path imports its pre-run confirms from here, next to the
// setting that turns the destructive-statement one off.
export { confirmRun } from './destructive-gate';

/** Flip the destructive-statement confirm. Turning a safety net OFF asks once
 *  (a stray click in a menu must not silently disarm it); turning it on doesn't. */
export async function toggleConfirmDestructive(): Promise<void> {
  if (!runSafety.confirmDestructive) return runSafety.setConfirmDestructive(true);
  const ok = await confirmer.ask(
    'DELETE or UPDATE without WHERE, DROP, TRUNCATE and ALTER TABLE … DROP will run on the first ⌘↵ on every connection not marked Prod or read-only (Prod keeps its typed confirmation; Read-only refuses writes). This applies on this device only.',
    { title: 'Stop confirming destructive statements?', confirmLabel: 'Turn off', cancelLabel: 'Keep confirming', danger: true },
  );
  if (ok) runSafety.setConfirmDestructive(false);
}

/** Default row-cap options (applied when a statement has no explicit LIMIT). */
export const ROW_LIMIT_OPTS: { label: string; value: number }[] = [
  { label: '100', value: 100 },
  { label: '500', value: 500 },
  { label: '1,000', value: 1000 },
  { label: '5,000', value: 5000 },
  { label: '10,000', value: 10000 },
  { label: '50,000', value: 50000 },
  // Unbounded rows, still bounded by the daemon's 32 MB response budget.
  { label: 'All (≤ 32 MB)', value: ROW_LIMIT_ALL },
];

export function setMask(on: boolean): void {
  database.tab.mask = on;
  // A masked tab's undo history (every pasted string) must not stay on disk.
  if (on) unpersistEditorState(TAB_HISTORY_PREFIX + database.tab.uid);
}

export function fmtTimeout(ms: number): string {
  return ms % 1000 === 0 ? `${ms / 1000}s` : `${ms} ms`;
}

export async function editTimeout(): Promise<void> {
  const t = database.tab;
  const v = await confirmer.promptText('Stop a statement that runs longer than this (milliseconds). Leave blank for no limit.', {
    title: 'Statement timeout',
    confirmLabel: 'Set timeout',
    initial: t.timeout_ms ? String(t.timeout_ms) : '',
    placeholder: 'e.g. 30000',
    validate: (raw) => (raw.trim() === '' || /^\d+$/.test(raw.trim()) ? null : 'Enter a whole number of milliseconds'),
  });
  if (v === null) return;
  const n = Number(v.trim());
  t.timeout_ms = n > 0 ? n : null;
}

/** "limit 500 · timeout 30s · masked" — empty when every setting is default. */
export function settingsSummary(rowLimit: number, tab: { timeout_ms?: number | null; mask?: boolean; continue_on_error?: boolean; refreshEvery?: number | null }): string {
  const limit = ROW_LIMIT_OPTS.find((o) => o.value === rowLimit)?.label ?? String(rowLimit);
  return [
    rowLimit !== DEFAULT_ROW_LIMIT ? `limit ${limit}` : '',
    tab.timeout_ms ? `timeout ${fmtTimeout(tab.timeout_ms)}` : '',
    tab.mask ? 'masked' : '',
    tab.continue_on_error ? 'continue on error' : '',
    tab.refreshEvery ? `refresh ${tab.refreshEvery}s` : '',
  ]
    .filter(Boolean)
    .join(' · ');
}

export function settingsMenuItems(): MenuItem[] {
  const tab = database.tab;
  return [
    { label: 'Row limit — an explicit LIMIT in the query overrides it', disabled: true },
    ...ROW_LIMIT_OPTS.map((o) => ({
      label: o.value === DEFAULT_ROW_LIMIT ? `${o.label} rows (default)` : `${o.label}${o.value === ROW_LIMIT_ALL ? '' : ' rows'}`,
      checked: database.rowLimit === o.value,
      action: () => database.setRowLimit(o.value),
    })),
    { separator: true },
    { label: 'Statement timeout…', icon: 'clock', hint: tab.timeout_ms ? fmtTimeout(tab.timeout_ms) : 'none', action: () => void editTimeout() },
    {
      label: 'Mask sensitive values',
      checked: !!tab.mask,
      title: 'The server redacts emails, tokens and keys before results leave the daemon',
      action: () => setMask(!tab.mask),
    },
    {
      label: 'Keep running after a failed statement',
      checked: !!tab.continue_on_error,
      title: 'A script runs every statement and lists each failure, instead of stopping at the first',
      action: () => (tab.continue_on_error = !tab.continue_on_error),
    },
    {
      label: 'Confirm destructive statements (DELETE/UPDATE without WHERE, DROP, TRUNCATE)',
      checked: runSafety.confirmDestructive,
      title: 'Safety: ask before DELETE / UPDATE without WHERE, DROP, TRUNCATE or ALTER TABLE … DROP on any connection (this device). Prod connections always take the typed confirm; Read-only ones refuse writes.',
      action: () => void toggleConfirmDestructive(),
    },
    { separator: true },
    { label: 'Refresh the result every — read-only, stops on an error', disabled: true },
    ...REFRESH_OPTS.map(([sec, label]) => ({ label, checked: (tab.refreshEvery ?? 0) === sec, disabled: sec > 0 && !tab.ran_statement, action: () => setRefresh(sec) })),
  ];
}

// ── Auto-refresh (C-214): the result on screen re-runs every N s, read-only ──
const REFRESH_OPTS = [[0, 'Off'], [5, '5 s'], [30, '30 s'], [60, '1 min']] as const;
const lastRefresh = new WeakMap<object, number>();
let refreshPoll: Poller | null = null;

/** One tick's decision. Waits while the page is hidden, the run is busy or the
 *  grid holds edits; an error (or no result to re-run) ends it. */
export function refreshStep(
  t: Pick<QueryTab, 'running' | 'error' | 'ran_statement' | 'refreshEvery' | 'ranCurrent'>,
  env: { hidden: boolean; pendingEdits: number; sinceMs: number },
): 'run' | 'wait' | 'stop' {
  if (!t.refreshEvery || t.error || !t.ran_statement || t.ranCurrent?.() === false) return 'stop';
  if (env.hidden || t.running || env.pendingEdits > 0 || env.sinceMs < t.refreshEvery * 1000) return 'wait';
  return 'run';
}

function stopRefreshIfUnused(): void {
  if (refreshPoll && !database.tabs.some((x) => x.refreshEvery)) {
    refreshPoll.stop();
    refreshPoll = null;
  }
}

export function refreshTick(): void {
  if (!database.tabs.some((x) => x.refreshEvery)) {
    stopRefreshIfUnused();
    return;
  }
  const t = database.tab;
  const hidden = (typeof document !== 'undefined' && (document.hidden || document.visibilityState === 'hidden')) || router.module !== 'database';
  const step = refreshStep(t, { hidden, pendingEdits: database.livePendingEdits, sinceMs: Date.now() - (lastRefresh.get(t) ?? 0) });
  if (step === 'stop' && t.refreshEvery) {
    t.refreshEvery = null;
    if (t.error) toasts.info('Auto-refresh stopped', 'The query failed.');
    else if (t.ranCurrent?.() === false) toasts.info('Auto-refresh stopped', 'The connection settings changed.');
    stopRefreshIfUnused();
  } else if (step === 'run' && t.ran_statement) {
    lastRefresh.set(t, Date.now());
    const maxRows = t.result?.auto_limited;
    void database.runQuery(t.ran_statement, t.ran_node, { keepOffset: true, transient: true, readOnly: true, ...(maxRows ? { maxRows } : {}) });
  }
}

function nextRefreshDelayMs(): number {
  if (router.module !== 'database') return 15_000;
  const now = Date.now();
  const active = database.tab;
  if (active?.refreshEvery) {
    return Math.max(1000, active.refreshEvery * 1000 - (now - (lastRefresh.get(active) ?? 0)));
  }
  let soonest = 15_000;
  for (const tab of database.tabs) {
    if (!tab.refreshEvery) continue;
    const due = tab.refreshEvery * 1000 - (now - (lastRefresh.get(tab) ?? 0));
    if (due < soonest) soonest = due;
  }
  return Math.max(1000, soonest);
}

export function setRefresh(sec: number): void {
  database.tab.refreshEvery = sec || null;
  lastRefresh.set(database.tab, Date.now());
  if (sec) {
    if (!refreshPoll) {
      refreshPoll = pollWhileVisible(refreshTick, {
        get ms() {
          return nextRefreshDelayMs();
        },
        jitter: 0,
        immediate: false,
      });
    } else {
      refreshPoll.reschedule?.();
    }
  } else stopRefreshIfUnused();
}
