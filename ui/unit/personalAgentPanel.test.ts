import { test } from 'node:test';
import assert from 'node:assert/strict';
import { PANEL_TABS, agentStatusLine, panelTab, resultCard } from '../src/modules/personal-agents/agentHome.ts';
import * as wording from '../src/modules/personal-agents/stepWords.ts';
import { loadSource } from './sourceHarness.ts';

test('every route slug, old ones included, lands on a panel tab', () => {
  assert.deepEqual(PANEL_TABS.map((t) => t.label), ['Routines', 'Runs', 'Memory', 'Setup']);
  const want: Record<string, string> = {
    '': 'routines', routines: 'routines', schedules: 'routines',
    history: 'activity', runs: 'activity', activity: 'activity',
    memory: 'memory', knowledge: 'memory', context: 'memory',
    about: 'about', general: 'about', overview: 'about', autonomy: 'about', anything: 'about',
  };
  for (const [slug, tab] of Object.entries(want)) assert.equal(panelTab(slug), tab, slug);
});

test('the list says what each agent is doing', () => {
  const s = { main: false, enabled: true, presence: 'idle' as const };
  assert.equal(agentStatusLine({ ...s, main: true }), 'Main agent. Ready');
  assert.equal(agentStatusLine({ ...s, presence: 'working', doing: 'nightly build' }), 'Working: nightly build');
  assert.equal(agentStatusLine({ ...s, presence: 'working' }), 'Working');
  assert.equal(agentStatusLine({ ...s, presence: 'needs_you', doing: 'x' }), 'Needs you');
  assert.equal(agentStatusLine({ ...s, enabled: false }), 'Paused');
  // Run now works on a paused agent: say both while it runs.
  assert.equal(agentStatusLine({ ...s, enabled: false, presence: 'working', doing: 'nightly build' }), 'Paused. Working: nightly build');
  assert.equal(agentStatusLine({ ...s, main: true, enabled: false, presence: 'needs_you' }), 'Main agent. Paused. Needs you');
});

test('a result card is the finding, then what follows it', () => {
  assert.deepEqual(resultCard('# Morning brief\n\n**Two builds failed on main**\n\nBoth stopped in the clipboard tests.\n## Next\n- fix it'),
    { title: 'Two builds failed on main', body: 'Both stopped in the clipboard tests. fix it' });
  assert.deepEqual(resultCard('All good'), { title: 'All good', body: '' });
  assert.ok([...resultCard(`T\n${'word '.repeat(200)}`).body].length <= 240);
  assert.deepEqual(resultCard(null), { title: '', body: '' });
});

function panelOpen(routed: boolean, leaves: boolean) {
  const saved = new Map<string, string>();
  const storage = { lsGet: (k: string) => saved.get(k) ?? null, lsSet: (k: string, v: string) => void saved.set(k, v) };
  const base = loadSource(new URL('../src/lib/components/side/detailOpen.svelte.ts', import.meta.url), { '../../storage': storage });
  const { AgentPanelOpen } = loadSource(new URL('../src/modules/personal-agents/agentPanelOpen.svelte.ts', import.meta.url), { '../../lib/components/side/detailOpen.svelte': base });
  const state = { routed };
  const panel = new AgentPanelOpen('k', () => state.routed, async () => { if (leaves) state.routed = false; return leaves; });
  return { panel, saved };
}

test('the panel closes only once its route could be left', async () => {
  const ok = panelOpen(true, true);
  ok.panel.set(false);
  await Promise.resolve(); await Promise.resolve();
  assert.equal(ok.panel.open, false);
  assert.equal(ok.saved.get('k'), '0');
  const kept = panelOpen(true, false);
  kept.panel.set(false);
  await Promise.resolve(); await Promise.resolve();
  assert.equal(kept.panel.open, true);
  assert.equal(kept.saved.has('k'), false);
});

test('a tab in the route opens the panel, as a sheet too', () => {
  const { panel } = panelOpen(true, true);
  panel.present(true);
  assert.equal(panel.open, true);
  const plain = panelOpen(false, true).panel;
  assert.equal(plain.open, true);
  plain.present(true);
  assert.equal(plain.open, false);
});

test('a working thread says the step it is at, until its turn ends', async () => {
  let offline = true;
  const { agentDoing } = loadSource(new URL('../src/modules/personal-agents/agentDoing.svelte.ts', import.meta.url), {
    get './stepWords'() { if (offline) throw new Error('offline'); return wording; },
  });
  const loaded = () => new Promise((done) => setTimeout(done, 0));
  const step = (turn_item: Record<string, unknown>, session_id = 't') => ({ type: 'turn_item.updated', session_id, turn_item: { status: 'running', title: null, ...turn_item } });
  const mine = (id: string) => id === 't';
  assert.equal(agentDoing.of('t'), null);
  // The wording loads with the first step; a failed load is tried again.
  const reading = step({ type: 'dynamic_tool', tool_name: 'Read', title: 'Reading the build log\nline 2' });
  agentDoing.fold(reading, mine);
  await loaded();
  assert.equal(agentDoing.of('t'), null);
  offline = false;
  // A turn that ends while it loads leaves nothing behind.
  agentDoing.fold(step({ type: 'command_execution', input: 'ls' }, 'gone'), () => true);
  agentDoing.fold({ type: 'turn.terminal', session_id: 'gone' }, mine);
  agentDoing.fold(reading, mine);
  await loaded();
  assert.equal(agentDoing.of('gone'), null);
  assert.equal(agentDoing.of('t'), 'Reading the build log');
  // A finished step, a subagent's step and one without words keep the last words.
  agentDoing.fold(step({ type: 'command_execution', input: 'make', status: 'completed' }), mine);
  agentDoing.fold(step({ type: 'command_execution', input: 'make', parent_item_id: 'p' }), mine);
  agentDoing.fold(step({ type: 'system_notice', message: 'x' }), mine);
  assert.equal(agentDoing.of('t'), 'Reading the build log');
  agentDoing.fold(step({ type: 'command_execution', input: 'cargo test' }), mine);
  assert.equal(agentDoing.of('t'), 'Running cargo test');
  // Another page's thread is not kept.
  agentDoing.fold(step({ type: 'reasoning', text: '', streaming: true }, 'other'), mine);
  assert.equal(agentDoing.of('other'), null);
  agentDoing.fold({ type: 'turn.terminal', session_id: 't' }, mine);
  assert.equal(agentDoing.of('t'), null);
  assert.equal(wording.stepWords({ type: 'dynamic_tool', title: 'x'.repeat(200) } as never)?.length, 80);
});
