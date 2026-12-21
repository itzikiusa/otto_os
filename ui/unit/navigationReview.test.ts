import test from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import { loadFrecency, recordUsage, FRECENCY_KEY } from '../src/lib/commandSearch.ts';
import { desktopShortcut, shortcutConflict } from '../src/lib/shortcutConflicts.ts';
import { inspectorFit, preserveReader } from '../src/shell/inspectorFit.ts';
import { nudgeLeading } from '../src/lib/sidePane.ts';
import { nextTabIndex } from '../src/lib/tabKeys.ts';

test('editor routes keep 520 pixels, with a passive drawer below the threshold', () => {
  for (const page of ['ide', 'git', 'threads', 'api', 'database', 'vault']) {
    for (const split of [false, true]) {
      assert.deepEqual(inspectorFit(page, 780, false, split), {overlay:false, maxWidth:260});
      assert.deepEqual(inspectorFit(page, 940, false, split), {overlay:false, maxWidth:420});
      assert.equal(inspectorFit(page, 779, false, split).overlay, true);
      assert.equal(inspectorFit(page, 360, true, split).overlay, true);
    }
  }
  assert.equal(preserveReader('git/r', 'git/r', false, true), false);
  assert.equal(preserveReader('git/r', 'git/r', true, true), true);
  assert.equal(preserveReader('git/r', 'git/t', true, true), false);
});

test('mirrored arrows use visual direction, Home and End use logical min and max', () => {
  assert.equal(nudgeLeading(0.5,'Home',{rtl:true}),0.25);
  assert.equal(nudgeLeading(0.5,'End',{rtl:true}),0.75);
  assert.equal(nextTabIndex('ArrowLeft', 0, 3, {rtl:true}), 1);
  assert.equal(nextTabIndex('ArrowRight', 1, 3, {rtl:true}), 0);
  assert.equal(nextTabIndex('Home', 1, 3, {rtl:true}), 0);
  assert.equal(nextTabIndex('End', 1, 3, {rtl:true}), 2);
});

test('recording rejects a desktop or page conflict before calling the host', async () => {
  let calls = 0;
  const c = componentFunctions(new URL('../src/modules/settings/ShortcutRow.svelte', import.meta.url),
    ['setChord'], { busy:false, error:'', id:'clipboard', chord:null, shortcutConflict, shortcuts:{set:async () => calls++} });
  assert.match(desktopShortcut('⌘,'), /Settings/);
  assert.match(shortcutConflict('Ctrl+2'), /Command bar · Switch space/);
  await c.setChord('Cmd+T');
  assert.match(c.error, /Desktop menu/);
  await c.setChord('Cmd+K');
  assert.match(c.error, /Floating bar/);
  assert.equal(calls, 0);
  await c.setChord('Cmd+Ctrl+F9');
  assert.equal(calls, 1);
});

test('both command surfaces reject disabled history and pane actions without consuming usage', async () => {
  let ran = 0;
  for (const [surface, fn] of [['shell/Palette','run'],['lib/components/FloatingBar','runCommand']]) {
    const c = componentFunctions(new URL('../src/'+surface+'.svelte', import.meta.url), [fn], {recordUsage:()=>ran++});
    for (const detail of ['No earlier page in this window', 'No later page in this window', 'Show the side pane to run this command']) {
      await c[fn]({detail,disabled:true,run:()=>ran++});
    }
  }
  assert.equal(ran,0);
});

test('offline navigation expires old visits and stays scoped on account changes', async () => {
  const local = new Map<string,string>();
  local.set('otto_sidebar_used.alice', JSON.stringify([['expired',Date.now()-31*86400000],['recent',Date.now()-10]]));
  const {navUsage}=loadSource(new URL('../src/lib/stores/navUsage.svelte.ts',import.meta.url),{
    '../api/client':{api:{get:async()=>{throw new Error('offline');}}},
    '../navBadge':{}, '../sidebar':{}, '../sidebarMore':{DEFAULT_SHOWN:['home']},
    '../storage':{lsGet:(k:string)=>local.get(k),lsSet:(k:string,v:string)=>local.set(k,v)}, './ui.svelte':{ui:{}},
  });
  navUsage.visit('alice','first');
  await navUsage.load();
  assert.deepEqual(Array.from(navUsage.used),['recent','home']);
  navUsage.visit('alice','second');
  assert.ok(navUsage.used.includes('first'));
  navUsage.visit('bob','second');
  assert.deepEqual(Array.from(navUsage.used),['home']);
  navUsage.visit(undefined,'other');
  assert.equal(navUsage.used,null);
  assert.equal(local.has('otto_sidebar_used'),false);
});

test('command usage never reads or writes the legacy key when signed out', () => {
  const store=new Map<string,string>([[FRECENCY_KEY, '{"hidden":{"count":3,"lastUsed":1}}']]);
  const g=globalThis as {localStorage?:unknown};
  g.localStorage={getItem:(k:string)=>store.get(k)??null,setItem:(k:string,v:string)=>store.set(k,v)};
  try {
    recordUsage('one',7,'alice');
    recordUsage('two',9,'bob');
    assert.deepEqual(loadFrecency('alice'),{one:{count:1,lastUsed:7}});
    assert.deepEqual(loadFrecency('bob'),{two:{count:1,lastUsed:9}});
    recordUsage('three');
    assert.deepEqual(loadFrecency(),{});
    assert.equal(store.get(FRECENCY_KEY),'{"hidden":{"count":3,"lastUsed":1}}');
  } finally { delete g.localStorage; }
});
