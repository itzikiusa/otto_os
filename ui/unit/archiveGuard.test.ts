// S14-02: archive kills the PTY, so every USER-FACING archive / restart entry
// point must go through the store's working-guard (`ws.requestArchive`,
// `ws.requestRestart` / `ws.confirmRestart`) — closing a busy tab always
// confirmed, these four paths used to abort a mid-turn agent silently.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { componentFunctions } from './componentFunctions.ts';

const read = (p: string): string => readFileSync(join(import.meta.dirname, '..', p), 'utf8');

const ARCHIVE_ENTRY_POINTS = [
  'src/modules/agents/SessionView.svelte',
  'src/shell/TabBar.svelte',
  'src/modules/agents/agentsRowMenu.ts', // the Agents list's row menu
  'src/modules/agents/TiledView.svelte',
  'src/modules/threads/threadMenu.ts',
  'src/shell/App.svelte',
];
// Only bulk archive here: it asks once for the whole selection.
const BULK_ONLY = 'src/modules/agents/AgentsInbox.svelte';

test('every user-facing archive goes through ws.requestArchive', () => {
  for (const f of ARCHIVE_ENTRY_POINTS) {
    const src = read(f);
    assert.doesNotMatch(src, /ws\.archiveSession\(/, `${f} archives without the working-guard`);
    assert.match(src, /ws\.requestArchive\(/, `${f} should use ws.requestArchive`);
  }
  assert.doesNotMatch(read(BULK_ONLY), /ws\.archiveSession\(/, `${BULK_ONLY} archives without the working-guard`);
});

test('archiving selected sessions asks before one that is mid-turn, and a No archives nothing', async () => {
  const run = async (working: string[], answer: boolean) => {
    const asked: number[] = [];
    const archived: string[][] = [];
    const list = componentFunctions(new URL(`../${BULK_ONLY}`, import.meta.url), ['runBulkAction', 'askClose'], {
      ws: { isAgentMidTurn: (id: string) => working.includes(id), archiveSessions: async (ids: string[]) => { archived.push(ids); return 0; }, killSessions: assert.fail },
      selectable: [{ id: 'a', title: 'Alpha' }, { id: 'b', title: 'Beta' }], liveSel: ['a', 'b'], selIds: ['a', 'b'],
      sel: { active: true }, bulkBusy: false, bulkFailed: null, toasts: { info: assert.fail },
      closeConfirm: (o: { working: number }) => { asked.push(o.working); return { message: 'Archive?' }; },
      confirmer: { ask: async () => answer }, checkOpenTabs() {}, setSelectMode() {},
    });
    await list.runBulkAction('archive', ['a', 'b'], false);
    return { asked, archived: archived.map((ids) => [...ids]) };
  };
  assert.deepEqual(await run(['b'], false), { asked: [1], archived: [] });
  assert.deepEqual(await run(['b'], true), { asked: [1], archived: [['a', 'b']] });
  assert.deepEqual(await run([], false), { asked: [], archived: [['a', 'b']] }, 'nothing works: archiving can be undone');
});

// Static pin only; the behaviour (fake confirmer, rows unknown to statusMap,
// shells vs agents, restart) is driven in closeTabSafety.test.ts (S14-301).
test('requestArchive confirms a working agent before archiving', () => {
  const store = read('src/lib/stores/workspace.svelte.ts');
  const fn = store.slice(store.indexOf('  async requestArchive(id: Id'), store.indexOf('  async unarchiveSession('));
  // Agents only: a plain shell's output is not a turn (isAgentMidTurn).
  assert.match(fn, /this\.isAgentMidTurn\(id, hint\)/);
  assert.match(fn, /confirmer\.ask\(/);
  assert.match(fn, /if \(!ok\) return false;/);
  assert.ok(fn.indexOf('confirmer.ask') < fn.indexOf('this.archiveSession(id)'), 'confirm before the archive');
});

test('Additional directories "Save & restart" runs the restart working-guard first', () => {
  const src = read('src/modules/agents/ExtraDirsModal.svelte');
  const fn = src.slice(src.indexOf('  async function saveDirs('));
  // The working-guard runs first inside saveAndRestartChoice (lib/freshRestart),
  // then the can't-resume ask; a cancel leaves before anything is saved.
  assert.match(fn, /saveAndRestartChoice\(session, \(\) => ws\.confirmRestart\(sessionId\), confirmer\)/);
  assert.match(fn, /if \(restart === null\) return;/);
  assert.ok(fn.indexOf('confirmRestart') < fn.indexOf('ws.restartSession'), 'guard before the restart');
});
