// The Side panel's pure rules (lib/rightTabs.ts): which tabs the rail shows
// where, what the open panel shows when the chosen tab isn't here, the
// VS Code-style rail click, the Git/Files folder, and the persisted per-
// workspace folder picks.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import {
  RIGHT_TABS,
  contextFolder,
  isPageTabId,
  parseFolderPicks,
  prunePicks,
  railClick,
  shownRightTab,
  visibleRightTabs,
  withFolderPick,
} from '../src/lib/rightTabs.ts';
import {
  addOpenTab,
  keepOnlyOpenTab,
  parseOpenTabs,
  removeOpenTab,
  resolveOpenTabs,
} from '../src/shell/rightPanelTabs.ts';

const ids = (place: Parameters<typeof visibleRightTabs>[0]) => visibleRightTabs(place).map((t) => t.id);

test('beside an agent session every tab is on the rail, in order', () => {
  assert.deepEqual(ids({ module: 'agents', session: true, browserVersion: 'v2' }), RIGHT_TABS.map((t) => t.id));
});

test('off a session the session-only tabs are hidden; pages hide the tab they already are', () => {
  assert.deepEqual(ids({ module: 'home', session: false, browserVersion: 'v2' }), ['git', 'files', 'notes', 'browser', 'api']);
  assert.deepEqual(ids({ module: 'git', session: false, browserVersion: 'v2' }), ['files', 'notes', 'browser', 'api']);
  assert.deepEqual(ids({ module: 'api', session: false, browserVersion: 'v2' }), ['git', 'files', 'notes', 'browser']);
  assert.deepEqual(ids({ module: 'browser', session: false, browserVersion: 'v2' }), ['git', 'files', 'notes', 'api']);
  // The classic per-session browser needs a session.
  assert.deepEqual(ids({ module: 'home', session: false, browserVersion: 'v1' }), ['git', 'files', 'notes', 'api']);
  assert.ok(ids({ module: 'agents', session: true, browserVersion: 'v1' }).includes('browser'));
  // A connection terminal on the Agents page is not an agent session.
  assert.ok(!ids({ module: 'agents', session: false, browserVersion: 'v2' }).includes('activity'));
});

test('the open panel shows the chosen tab when it exists here, else the first one (choice kept)', () => {
  assert.equal(shownRightTab('activity', ['git', 'files', 'activity']), 'activity');
  assert.equal(shownRightTab('activity', ['git', 'files']), 'git');
  assert.equal(shownRightTab('page:vault-details', ['page:vault-details', 'git']), 'page:vault-details');
  assert.equal(shownRightTab('git', []), null);
});

test('rail click: another tab opens it, the shown one collapses, a collapsed rail reopens', () => {
  assert.deepEqual(railClick(false, 'git', 'files'), { open: true, tab: 'files' });
  assert.deepEqual(railClick(true, 'git', 'files'), { open: true, tab: 'files' });
  assert.deepEqual(railClick(true, 'files', 'files'), { open: false, tab: 'files' });
  assert.deepEqual(railClick(false, 'files', 'files'), { open: true, tab: 'files' });
});

test('Git/Files folder: the session cwd in a session, else the pick, else the workspace root', () => {
  assert.equal(contextFolder({ session: true, sessionCwd: '/repo/a', picked: '/other', workspaceRoot: '/ws' }), '/repo/a');
  assert.equal(contextFolder({ session: true, sessionCwd: '', workspaceRoot: '/ws' }), '/ws');
  assert.equal(contextFolder({ session: false, sessionCwd: '/repo/a', picked: '/other', workspaceRoot: '/ws' }), '/other');
  assert.equal(contextFolder({ session: false, sessionCwd: '/repo/a', picked: null, workspaceRoot: '/ws' }), '/ws');
  assert.equal(contextFolder({ session: false }), '');
});

test('folder picks round-trip per workspace and ignore malformed storage', () => {
  assert.deepEqual(parseFolderPicks(null), {});
  assert.deepEqual(parseFolderPicks('nope'), {});
  assert.deepEqual(parseFolderPicks('[1,2]'), {});
  assert.deepEqual(parseFolderPicks('{"a":"/x","b":3,"c":"rel/path","d":"~/y"}'), { a: '/x', d: '~/y' });
  let picks = withFolderPick({}, 'w1', '/code/one');
  picks = withFolderPick(picks, 'w2', '/code/two');
  assert.deepEqual(parseFolderPicks(JSON.stringify(picks)), { w1: '/code/one', w2: '/code/two' });
  assert.deepEqual(withFolderPick(picks, 'w1', null), { w2: '/code/two' });
});

test('page tab ids are namespaced', () => {
  assert.ok(isPageTabId('page:vault-details'));
  assert.ok(!isPageTabId('git'));
});

test('picks of workspaces that no longer exist are pruned (same object when nothing changes)', () => {
  const picks = { w1: '/a', w2: '/b' };
  assert.deepEqual(prunePicks(picks, ['w1']), { w1: '/a' });
  assert.equal(prunePicks(picks, ['w1', 'w2', 'w3']), picks);
  assert.deepEqual(prunePicks(picks, []), {});
});

test('RightPanel flushNotes clears earlier failed draft A when newer save B succeeds (I3 Medium)', async () => {
  const failedNotesDrafts = new Map<string, { text: string; error: string; token: string | null; rev: number }>();
  const lastSavedNotesRev = new Map<string, number>();
  const notesKey = (wsId: string, tok: string | null) => `${tok ?? ''}\0${wsId}`;
  let failNext = true;
  const ctx = componentFunctions(
    new URL('../src/shell/RightPanel.svelte', import.meta.url),
    ['flushNotes', 'onNotesInput'],
    {
      saveTimer: null,
      notes: 'draft A',
      notesLoadedFor: 'ws1',
      saveState: 'idle',
      notesError: '',
      notesRevision: 0,
      notesSaveSeq: 0,
      notesQueue: Promise.resolve(),
      pendingNotes: null,
      failedNotesDrafts,
      lastSavedNotesRev,
      notesKey,
      getToken: () => 'tok1',
      loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)),
      toastError: () => {},
      ws: {
        saveNotes: async () => {
          if (failNext) throw new Error('offline');
        },
      },
    },
  );
  // Save A fails -> recorded under (ws1, tok1, rev 1).
  ctx.onNotesInput();
  await ctx.flushNotes();
  assert.equal(ctx.saveState, 'error');
  assert.equal(failedNotesDrafts.get(notesKey('ws1', 'tok1'))?.text, 'draft A');
  // Another auth identity never collides with tok1's failed draft.
  assert.equal(failedNotesDrafts.get(notesKey('ws1', 'tok2')), undefined);
  // Edit to B and save succeeds -> clears earlier failed draft A even though text differs.
  failNext = false;
  ctx.notes = 'draft B';
  ctx.onNotesInput();
  await ctx.flushNotes();
  assert.equal(ctx.saveState, 'saved');
  assert.equal(failedNotesDrafts.has(notesKey('ws1', 'tok1')), false, 'newer successful save B must clear failed draft A');
});

test('on-demand open tabs: parseOpenTabs deduplicates and ignores malformed input', () => {
  assert.deepEqual(parseOpenTabs(null), []);
  assert.deepEqual(parseOpenTabs('not-json'), []);
  assert.deepEqual(parseOpenTabs('{}'), []);
  assert.deepEqual(parseOpenTabs('["git","files","git","",42,"notes"]'), ['git', 'files', 'notes']);
});

test('on-demand open tabs: resolveOpenTabs keeps page-available order and always includes shown', () => {
  const avail = [
    { id: 'git', label: 'Git' },
    { id: 'files', label: 'Files' },
    { id: 'notes', label: 'Notes' },
  ];
  assert.deepEqual(
    resolveOpenTabs(avail, ['notes', 'activity', 'files'], 'files').map((t) => t.id),
    ['notes', 'files'],
  );
  // Active tab not yet in openIds is always surfaced so the header matches the body.
  assert.deepEqual(
    resolveOpenTabs(avail, ['notes'], 'git').map((t) => t.id),
    ['notes', 'git'],
  );
  assert.deepEqual(resolveOpenTabs(avail, [], null), []);
});

test('on-demand open tabs: addOpenTab, removeOpenTab and keepOnlyOpenTab handle tab switching & drawer collapse', () => {
  const initial = ['git', 'files'];
  assert.equal(addOpenTab(initial, 'git'), initial);
  assert.deepEqual(addOpenTab(initial, 'notes'), ['git', 'files', 'notes']);

  // Closing an inactive tab keeps the active tab selected.
  assert.deepEqual(removeOpenTab(['git', 'files', 'notes'], ['git', 'files', 'notes'], 'notes', 'files'), {
    openIds: ['git', 'files'],
    nextActive: 'files',
  });
  // Closing the active tab selects the neighbor at the same/previous index.
  assert.deepEqual(removeOpenTab(['git', 'files', 'notes'], ['git', 'files', 'notes'], 'files', 'files'), {
    openIds: ['git', 'notes'],
    nextActive: 'notes',
  });
  assert.deepEqual(removeOpenTab(['git', 'files'], ['git', 'files'], 'files', 'files'), {
    openIds: ['git'],
    nextActive: 'git',
  });
  // Closing the last visible tab returns nextActive: null (collapsing the drawer) while preserving off-page tabs.
  assert.deepEqual(removeOpenTab(['activity', 'git'], ['git', 'files'], 'git', 'git'), {
    openIds: ['activity'],
    nextActive: null,
  });

  const only = keepOnlyOpenTab(['git', 'files', 'notes'], 'files');
  assert.deepEqual(only, ['files']);
  assert.equal(keepOnlyOpenTab(only, 'files'), only);
});

test('RightPanel selectTab, closeTab and collapse drive on-demand drawer state cleanly', () => {
  const setRightCalls: Array<[boolean, string]> = [];
  let toggleCount = 0;
  const pageEvents: boolean[] = [];
  let nextCloseResult: string | null = 'files';
  const ensured: string[] = [];

  const ctx = componentFunctions(
    new URL('../src/shell/RightPanel.svelte', import.meta.url),
    ['selectTab', 'closeTab', 'collapse'],
    {
      shown: 'page:agents-session',
      asideEl: null,
      addBtnEl: null,
      tick: () => Promise.resolve(),
      rightPanel: {
        pageTabs: [{ id: 'page:agents-session', onshow: (v: boolean) => pageEvents.push(v) }],
        ensureOpenTab: (id: string) => ensured.push(id),
        closeOpenTab: () => nextCloseResult,
      },
      ui: {
        rightTabNow: 'git',
        setRight: (open: boolean, tab: string) => setRightCalls.push([open, tab]),
        toggleRight: () => {
          toggleCount += 1;
        },
      },
    },
  );

  ctx.selectTab('files');
  assert.deepEqual(ensured, ['files']);
  assert.deepEqual(setRightCalls, [[true, 'files']]);

  ctx.closeTab('page:agents-session');
  assert.deepEqual(pageEvents, [false]);
  assert.deepEqual(setRightCalls.at(-1), [true, 'files']);

  nextCloseResult = null;
  ctx.closeTab('files');
  assert.deepEqual(setRightCalls.at(-1), [false, 'git']);

  ctx.collapse();
  assert.equal(toggleCount, 1);
  assert.deepEqual(pageEvents, [false, false]);
});
