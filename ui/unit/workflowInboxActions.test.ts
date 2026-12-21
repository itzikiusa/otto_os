import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';

const page = new URL('../src/modules/workflows/WorkflowsPage.svelte', import.meta.url);

function inbox() {
  const ws = { currentId: 'one' };
  const calls: string[] = [];
  const ctx = componentFunctions(page, ['runMenu'], {
    ws, inboxFold: (state: string) => state, isPageActive: () => true,
    toastError: (message: string) => calls.push(message),
  }, {
    get './runs/runActions'() {
      calls.push('import');
      return { stopRun: (id: string) => calls.push(id) };
    },
  });
  const stop = (state: string) => ctx.runMenu({ id: 'run-1', state }).find((item: { icon?: string }) => item.icon === 'stop');
  return { ws, calls, ctx, stop };
}

test('the inbox loads run actions only when Stop is selected on a live run', async () => {
  const { calls, stop } = inbox();
  assert.equal(stop('recent'), undefined);
  const action = stop('running').action;
  assert.deepEqual(calls, []);
  await action();
  assert.deepEqual(calls, ['import', 'run-1']);
});

test('a delayed import cannot open a stop confirmation in a different workspace', async () => {
  const { ws, calls, stop } = inbox();
  const action = stop('running').action;
  const pending = action();
  ws.currentId = 'two';
  await pending;
  await action();
  assert.deepEqual(calls, ['import']);
});

test('an inbox action load failure is surfaced without stopping the run', async () => {
  const { ctx, calls, stop } = inbox();
  ctx.require = () => { throw new Error('load failed'); };
  await stop('running').action();
  assert.deepEqual(calls, ['Couldn’t stop the run']);
});
