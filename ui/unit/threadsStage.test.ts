// The new-thread stage and the Threads page frame (round 5, T-STAGE): which
// folder a new thread starts in (newThreadDefaults.ts), folder names, the
// same-checkout warning, the access caution, closing a thread with children
// (threadClosePlan.ts), the toolbar ⋯ per viewport (threadsPageMenu.ts) and
// the right panel's width at 1280 (threadsLayout.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  accessCaution,
  canonicalPath,
  defaultStageFolder,
  folderCandidates,
  folderLabel,
  parentHint,
  stageAccess,
  threadsInCheckout,
} from '../src/modules/threads/newThreadDefaults.ts';
import { closeWithChildrenDialog, openDescendants } from '../src/modules/threads/threadClosePlan.ts';
import { threadsPageMenu, RELATED_LABEL, TERMINAL_LABEL } from '../src/modules/threads/threadsPageMenu.ts';
import { MIN_CONVERSATION_W, SURFACE_W } from '../src/modules/threads/threadsLayout.ts';
import { DETAIL_PANE, detailFit } from '../src/lib/components/side/paneKeys.ts';

const HOME = '/Users/me';
const billing = { name: 'billing-service', path: '/Users/me/code/billing' };
const web = { name: 'web', path: '/Users/me/code/web' };
const wsBilling = { name: 'Billing WS', root_path: '/Users/me/code/billing' };

test('stage folder: home until the workspace loads, then the workspace — no pick needed', () => {
  const base = { repos: [], recentCwds: [], lastProject: null, homePath: HOME };
  // Workspace not loaded yet (or none): the home folder, labelled as such.
  assert.deepEqual(defaultStageFolder({ ...base, workspace: null }), { path: HOME, kind: 'home' });
  // It arrives: the same inputs re-derive to its repo (the old bug seeded
  // `~` once and never looked again).
  assert.deepEqual(defaultStageFolder({ ...base, workspace: wsBilling, repos: [billing] }), { path: billing.path, kind: 'repo' });
  // A workspace with no repo: its root.
  assert.deepEqual(defaultStageFolder({ ...base, workspace: { name: 'Docs', root_path: '/Users/me/docs' } }), { path: '/Users/me/docs', kind: 'workspace' });
});

test('stage folder: workspace root wins over unrelated repos[0]; repos[0] only when root is home/empty', () => {
  const ws = { name: 'Mono', root_path: '/Users/me/code' };
  const base = { workspace: ws, repos: [billing, web], lastProject: null, homePath: HOME };
  // A recent thread in this workspace picks its repo.
  assert.equal(defaultStageFolder({ ...base, recentCwds: ['/tmp/x', '/Users/me/code/web/src'] }).path, web.path);
  // With no recent threads and a non-home workspace root that isn't itself a repo,
  // prefer the workspace root rather than jumping to repos[0].
  assert.deepEqual(defaultStageFolder({ ...base, recentCwds: [] }), { path: '/Users/me/code', kind: 'workspace' });
  // Even with a single attached repo outside workspace.root_path (e.g. Support + bo_common_ui),
  // stay in workspace.root_path instead of surprising the user with repos[0].
  const support = { name: 'Support', root_path: '/Users/me/Otto/Support' };
  const attached = { name: 'bo_common_ui', path: '/Users/me/repos/bo_common_ui' };
  assert.deepEqual(
    defaultStageFolder({ workspace: support, repos: [attached], recentCwds: [], lastProject: null, homePath: HOME }),
    { path: '/Users/me/Otto/Support', kind: 'workspace' },
  );
  // When workspace.root_path IS a registered repo, tag it as 'repo'.
  assert.deepEqual(
    defaultStageFolder({ ...base, repos: [billing, { name: 'root', path: '/Users/me/code' }], recentCwds: [] }),
    { path: '/Users/me/code', kind: 'repo' },
  );
  // Only fall back to repos[0] when workspace.root_path is home or empty.
  assert.deepEqual(
    defaultStageFolder({ workspace: { name: 'Home WS', root_path: HOME }, repos: [billing], recentCwds: [], lastProject: null, homePath: HOME }),
    { path: billing.path, kind: 'repo' },
  );
  assert.deepEqual(
    defaultStageFolder({ workspace: { name: 'Virtual WS', root_path: '' }, repos: [billing], recentCwds: [], lastProject: null, homePath: HOME }),
    { path: billing.path, kind: 'repo' },
  );
});

test('stage folder: the last project wins only inside this workspace', () => {
  const base = { workspace: wsBilling, repos: [billing], recentCwds: [], homePath: HOME };
  assert.deepEqual(defaultStageFolder({ ...base, lastProject: '/Users/me/code/billing/api' }), { path: '/Users/me/code/billing/api', kind: 'last' });
  // Another workspace's project never leaks in.
  assert.equal(defaultStageFolder({ ...base, lastProject: '/Users/me/elsewhere' }).kind, 'repo');
  assert.deepEqual(
    defaultStageFolder({ workspace: { name: 'Support', root_path: '/Users/me/Otto/Support' }, repos: [], recentCwds: [], lastProject: '/Users/me/code/other-ws', homePath: HOME }),
    { path: '/Users/me/Otto/Support', kind: 'workspace' },
  );
  // No workspace: the last Scratch project, else home.
  assert.deepEqual(defaultStageFolder({ workspace: null, repos: [], recentCwds: [], lastProject: '/tmp/play', homePath: HOME }), { path: '/tmp/play', kind: 'last' });
});

test('folder names: Home, repo, workspace, then the folder; /private twins fold', () => {
  const n = { homePath: HOME, repos: [billing], workspaces: [{ name: 'Docs WS', root_path: '/Users/me/docs' }] };
  assert.equal(folderLabel(HOME, n), 'Home');
  assert.equal(folderLabel('~', n), 'Home');
  assert.equal(folderLabel('/Users/me/code/billing/', n), 'billing-service');
  assert.equal(folderLabel('/Users/me/docs', n), 'Docs WS');
  assert.equal(folderLabel('/Users/me/play/sandbox', n), 'sandbox');
  assert.equal(canonicalPath('/private/var/folders/T/x/'), '/var/folders/T/x');
  // A long parent keeps its tail.
  assert.equal(parentHint('/Users/me/a/very/long/parent/path/name', HOME, 14), '…g/parent/path');
  assert.equal(parentHint('/Users/me/a/app', HOME), '~/a');
});

test('folder menu rows: one per folder, never two identical names without the parent', () => {
  const n = { homePath: HOME, repos: [], workspaces: [] };
  const rows = folderCandidates(
    [
      { path: '/var/folders/T/repo', label: 'Billing WS' },
      { path: '/private/var/folders/T/repo' },
      { path: '/Users/me/a/app' },
      { path: '/Users/me/b/app' },
      { path: HOME },
    ],
    n,
  );
  assert.deepEqual(rows.map((r) => r.label), ['Billing WS', 'app', 'app', 'Home']);
  assert.deepEqual(rows.map((r) => r.hint), [undefined, '~/a', '~/b', undefined]);
});

test('same checkout: live writable threads in the folder, not read-only, dormant or closed ones', () => {
  const rows = [
    { id: 'a', cwd: '/r/app', status: 'working' },
    { id: 'b', cwd: '/r/app/src', status: 'idle' },
    { id: 'c', cwd: '/r/app', status: 'closed' },
    { id: 'd', cwd: '/r/app', status: 'dormant' },
    { id: 'e', cwd: '/r/app', status: 'working', meta: { read_only: true } },
    { id: 'f', cwd: '/r/app-wt', status: 'working' },
    { id: 'g', cwd: '/private/r/app', status: 'awaiting_permission' },
  ];
  assert.deepEqual(threadsInCheckout(rows, '/r/app').map((r) => r.id), ['a', 'b']);
  assert.deepEqual(threadsInCheckout(rows, '/r/app', 'a').map((r) => r.id), ['b']);
  assert.deepEqual(threadsInCheckout(rows, ''), []);
});

test('access: the saved default is shown, Full access in home / outside git gets one caution', () => {
  assert.equal(stageAccess(null, true), 'full-access');
  assert.equal(stageAccess(null, false), 'approval-required');
  assert.equal(stageAccess(null, null), 'approval-required');
  assert.equal(stageAccess('auto-accept-edits', true), 'auto-accept-edits');
  assert.match(accessCaution('full-access', { home: true, repo: false }) ?? '', /home folder/);
  assert.match(accessCaution('full-access', { home: false, repo: false }) ?? '', /outside a git repository/);
  assert.equal(accessCaution('full-access', { home: false, repo: true }), null);
  assert.equal(accessCaution('full-access', { home: false, repo: null }), null);
  assert.equal(accessCaution('approval-required', { home: true, repo: false }), null);
});

test('closing a parent: its open children (and theirs) are offered, closed ones are not', () => {
  const kid = (id: string, parent: string, status = 'working') => ({ id, status, meta: { child_of: { id: parent, by: 'agent' } } });
  const rows = [{ id: 'p', status: 'idle' }, kid('a', 'p'), kid('b', 'p', 'closed'), kid('c', 'a'), kid('x', 'other')];
  assert.deepEqual(openDescendants(rows, 'p').map((r) => r.id), ['a', 'c']);
  assert.deepEqual(openDescendants(rows, 'x'), []);
  const d = closeWithChildrenDialog('Fix the build', 2);
  assert.match(d.message, /2 threads opened from it keep running\./);
  assert.deepEqual(d.options.map((o) => [o.label, o.value, o.kind]), [['Close only this', 'this', 'normal'], ['Close all 3', 'all', 'danger']]);
  assert.match(closeWithChildrenDialog('X', 1).message, /1 thread opened from it keeps running\./);
});

const noop = () => {};
const acts = { newThread: noop, related: noop, toggleCard: noop, layout: noop, toggleTerminal: noop };
const labels = (items: { label?: string; separator?: boolean }[]) => items.map((i) => (i.separator ? '—' : i.label));
const runtimeItems = [
  { label: 'Pin thread' }, { label: 'Open beside' }, { label: 'Open in IDE' }, { label: 'Rename…' },
  { label: 'Terminal drawer', checked: false }, { label: 'Allow UI control', checked: false }, { label: 'Continue on phone…' },
  { separator: true }, { label: 'Move to History' }, { label: 'Close thread…' }, { label: 'Delete thread…' },
];

test('toolbar ⋯ on desktop: at most 9 entries, one terminal, layout in View', () => {
  const items = threadsPageMenu({ threadItems: runtimeItems, layout: 'single', terminalOpen: false, cardOn: false, threadId: 'x', sidebarVisible: true }, acts);
  const rows = items.filter((i) => !i.separator);
  assert.ok(rows.length <= 9, labels(items).join(', '));
  assert.equal(rows.filter((i) => /terminal/i.test(i.label ?? '')).length, 1);
  assert.deepEqual(labels(items), [
    'Open in IDE', 'Rename…', 'Terminal drawer', 'Allow UI control', 'Continue on phone…', '—', 'Close thread…', 'Delete thread…', '—', RELATED_LABEL, 'View',
  ]);
  const view = items.find((i) => i.label === 'View');
  assert.deepEqual(labels(view?.children ?? []), ['Single thread', 'Split', 'Grid', '—', 'Thread details']);
  // The page's drawer open: that one (checked) replaces the thread's.
  const open = threadsPageMenu({ threadItems: runtimeItems, layout: 'single', terminalOpen: true, cardOn: false, threadId: 'x', sidebarVisible: true }, acts);
  const term = open.filter((i) => /terminal/i.test(i.label ?? ''));
  assert.equal(term.length, 1);
  assert.equal(term[0].label, TERMINAL_LABEL);
  assert.equal(term[0].checked, true);
  // Sidebar hidden: New thread comes back (its pencil is gone).
  const hidden = threadsPageMenu({ threadItems: [], layout: 'single', terminalOpen: false, cardOn: true, threadId: null, sidebarVisible: false }, acts);
  assert.deepEqual(labels(hidden), ['New thread', TERMINAL_LABEL, 'View']);
});

test('toolbar ⋯ sidebar toggle: Hide in View when visible (keeps ≤ 9 top-level), Show at top-level when hidden', () => {
  let toggled = 0;
  const withSidebar = { ...acts, toggleSidebar: () => { toggled++; } };
  const shown = threadsPageMenu({ threadItems: runtimeItems, layout: 'single', terminalOpen: false, cardOn: false, threadId: 'x', sidebarVisible: true }, withSidebar);
  const topRows = shown.filter((i) => !i.separator);
  assert.ok(topRows.length <= 9, labels(shown).join(', '));
  const hideRow = shown.find((i) => i.label === 'View')?.children?.find((i) => i.label === 'Hide Threads sidebar');
  assert.equal(hideRow?.hint, '⌘B');
  hideRow?.action?.();
  assert.equal(toggled, 1);

  const hidden = threadsPageMenu({ threadItems: [], layout: 'single', terminalOpen: false, cardOn: true, threadId: null, sidebarVisible: false }, withSidebar);
  assert.deepEqual(labels(hidden), ['New thread', 'Show Threads sidebar', TERMINAL_LABEL, 'View']);
  const showRow = hidden.find((i) => i.label === 'Show Threads sidebar');
  assert.equal(showRow?.hint, '⌘B');
  showRow?.action?.();
  assert.equal(toggled, 2);

  // Compact / phone never shows desktop sidebar toggle.
  const phone = threadsPageMenu({ threadItems: [], layout: 'single', terminalOpen: false, cardOn: null, threadId: null, compact: true, phone: true, sidebarVisible: false }, withSidebar);
  assert.ok(!labels(phone).includes('Show Threads sidebar'));
  assert.ok(!labels(phone).includes('Hide Threads sidebar'));
});

test('toolbar ⋯ on a phone: no Split / Grid, no hand-off to the phone, New thread offered', () => {
  const items = threadsPageMenu({ threadItems: runtimeItems, layout: 'single', terminalOpen: false, cardOn: null, threadId: 'x', compact: true, phone: true }, acts);
  const all = labels(items);
  for (const gone of ['View', 'Split', 'Grid', 'Single thread', 'Continue on phone…', 'Open beside', 'Pin thread']) assert.ok(!all.includes(gone), gone);
  assert.ok(all.includes('New thread'));
  assert.equal(all.filter((l) => /terminal/i.test(l ?? '')).length, 1);
  // An iPad (compact, not a phone) can still hand a thread to the phone.
  const ipad = threadsPageMenu({ threadItems: runtimeItems, layout: 'single', terminalOpen: false, cardOn: null, threadId: 'x', compact: true }, acts);
  assert.ok(labels(ipad).includes('Continue on phone…'));
  assert.ok(!labels(ipad).includes('View'));
});

test('the inspector (a DetailPane) keeps the conversation 600 px, else becomes a sheet — one floor, no flip-flop', () => {
  // 1280: 44 rail + 280 list + 36 Side panel rail → a 920 px content row.
  assert.deepEqual(detailFit(920, 380, DETAIL_PANE, MIN_CONVERSATION_W), { sheet: false, shown: 320 });
  // Opening a surface there keeps it inline too (the same floor decides).
  assert.equal(detailFit(920, SURFACE_W, { default: SURFACE_W, min: 300, max: 1200 }, MIN_CONVERSATION_W).sheet, false);
  assert.deepEqual(detailFit(1200, 380, DETAIL_PANE, MIN_CONVERSATION_W), { sheet: false, shown: 380 }, 'list hidden');
  assert.equal(detailFit(840, 380, DETAIL_PANE, MIN_CONVERSATION_W).sheet, true, 'no room for 600 + 300: a sheet, never an overlap');
  // 1440 with the list open (row 1080): ≥ 480 for Changes.
  assert.ok(detailFit(1080, SURFACE_W, { default: SURFACE_W, min: 300, max: 1200 }, MIN_CONVERSATION_W).shown >= 480);
  // "Wide": everything but the conversation's floor.
  assert.equal(detailFit(1080, 380, DETAIL_PANE, MIN_CONVERSATION_W, true).shown, 1080 - 600);
});
