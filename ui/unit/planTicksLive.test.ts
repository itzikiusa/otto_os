// Boxes ticked on one plan in two windows: a save carries the whole plan, so it
// must carry the other window's ticks too.
import assert from 'node:assert/strict';
import test from 'node:test';
import { initComponent, loadRunes, reactive, settle } from './componentInit.ts';

const plan = (a: string, b: string, c = ' ') => `### Task 1: Build\n- [${a}] one\n- [${b}] two\n### Task 2: Ship\n- [${c}] three\n`;

async function open(body: string) {
  const server = { id: 'v1', version_no: 1, kind: 'plan', body_md: body };
  const saves: string[] = [], warned: string[] = [];
  let sync!: () => Promise<void>;
  let hold: Promise<void> | null = null;
  const product = Object.assign(reactive({ selectedId: 's1', detail: { story: { id: 's1' } }, versions: [] as object[] }), {
    captureSelection: () => () => true,
    loadVersions: async () => { product.versions = [{ ...server }]; },
    getVersion: async () => ({ ...server }),
    savePlan: async (next: string) => { await hold; saves.push(next); server.body_md = next; },
    onSync: (fn: () => Promise<void>) => { sync = fn; return () => {}; },
    onSectionChange: () => () => {},
    onPlanRun: () => () => {},
  });
  const timers: (() => void)[] = [];
  const { c, destroy } = initComponent('modules/product/PlanTab.svelte', {
    imports: {
      'lib/stores/product.svelte': { product },
      'lib/providers': { agentProviders: () => ['claude'], defaultAgentProvider: () => 'claude' },
      'lib/toast.svelte': { toasts: { warn: (t: string) => warned.push(t), info() {}, success() {} } },
      'lib/plural': { plural: (n: number, w: string) => `${n} ${w}` },
    },
    real: ['modules/product/plan_parse', 'modules/product/planTicks', 'modules/product/storyReset.svelte'],
    globals: { setTimeout: (fn: () => void) => { timers.push(fn); return timers.length; }, clearTimeout: (id: number) => { timers[id - 1] = () => {}; } },
    expose: ['body', 'cycleItem'],
  });
  await settle();
  const fire = async () => { for (const fn of timers.splice(0)) fn(); await settle(); };
  return { c, destroy, server, saves, warned, fire, sync: () => sync(), holdSave: (p: Promise<void> | null) => { hold = p; } };
}

test('a box ticked here is saved together with one ticked elsewhere meanwhile', async () => {
  const p = await open(plan(' ', ' '));
  await p.c.cycleItem(1, 'in_progress');
  p.server.body_md = plan(' ', 'x', '~');
  await p.sync();
  await p.fire();
  assert.deepEqual(p.saves, [plan('x', 'x', '~')]);
  assert.equal(p.c.body, plan('x', 'x', '~'), 'both show here too');
  assert.deepEqual(p.warned, []);
  p.destroy();
});

test('a box ticked while a save is running goes with the next save', async () => {
  const p = await open(plan(' ', ' '));
  await p.c.cycleItem(1, 'in_progress');
  let release!: () => void;
  p.holdSave(new Promise((r) => { release = r; }));
  await p.fire();
  await p.c.cycleItem(2, 'in_progress');
  await p.fire();
  p.holdSave(null);
  release();
  await settle();
  await p.fire();
  assert.equal(p.saves.at(-1), plan('x', 'x'));
  assert.equal(p.c.body, plan('x', 'x'));
  p.destroy();
});

test('a tick whose step is gone from the newer plan is reported, not silently lost', async () => {
  const p = await open(plan(' ', ' '));
  await p.c.cycleItem(1, 'in_progress');
  p.server.body_md = '### Task 1: Build\n- [ ] two\n- [ ] four\n';
  await p.fire();
  assert.equal(p.saves.length, 0, 'nothing of ours is left to save');
  assert.equal(p.c.body, p.server.body_md);
  assert.equal(p.warned.length, 1);
  p.destroy();
});

test('ticks follow their step when lines moved', () => {
  const { mergeTicks } = loadRunes('modules/product/planTicks', { real: ['modules/product/plan_parse'] });
  const moved = 'Intro\n' + plan(' ', 'x');
  assert.deepEqual(mergeTicks(plan(' ', ' '), plan('x', ' '), moved), { body: 'Intro\n' + plan('x', 'x'), lost: 0 });
  assert.deepEqual(mergeTicks(plan(' ', ' '), plan('x', ' '), plan(' ', ' ')), { body: plan('x', ' '), lost: 0 });
});
