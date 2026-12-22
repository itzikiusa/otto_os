// The engine's words for a flow's work, said in Factory's words, and the
// folder a new thread starts in when it comes from a run's agent.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { agentThreadTitle, flowNoticeText, flowStepWord, isEnginePrompt, withStepWords } from '../src/lib/flowWords.ts';
import { flowRunOfPath, isOttoWorktree } from '../src/lib/flowWorktree.ts';
import { childThreadStatusOf } from '../src/modules/threads/runtime/agentTasks.ts';
import { loadSource } from './sourceHarness.ts';

const ID = '01KXY3Z8Q4T6V9W2B5N7M1C0DF';

test('a run agent’s thread says who it is, never an id', () => {
  assert.equal(agentThreadTitle('Blueprint · task-list'), 'Plan and checks');
  assert.equal(agentThreadTitle('Blueprint · task-list-coverage'), 'Plan and checks');
  assert.equal(agentThreadTitle(`Build · task-${ID}-0`), 'Build · Builder');
  assert.equal(agentThreadTitle(`Build · task-${ID}-0-skills`), 'Build · Builder');
  assert.equal(agentThreadTitle(`Verify · task-${ID}-2`), 'Verify · Fixer');
  assert.equal(agentThreadTitle(`Build · review-${ID}-0`), 'Build · Reviewer');
  assert.equal(agentThreadTitle('Review · fix-tasks-1'), 'Review · Fixer');
  assert.equal(agentThreadTitle('Plan & Architecture · planner-0'), 'Plan & Architecture · Planner');
  assert.equal(agentThreadTitle('Plan Review · review-plan'), 'Plan Review');
  assert.equal(agentThreadTitle('Add a greeting'), 'Add a greeting');
});

test('only the engine’s own notices change, older ones too', () => {
  assert.equal(flowNoticeText('▶ Thread Flow "Fix login" (Bug Fix) started.\nObjective: x'), '▶ Work item "Fix login" (Bug Fix) started.\nObjective: x');
  assert.equal(flowNoticeText('✓ Thread Flow completed.\n\nAll good'), '✓ Work item done.\n\nAll good');
  assert.equal(flowNoticeText('✗ Thread Flow failed: no disk\nResume it from the flow when ready.'), '✗ Work item failed: no disk\nContinue it in Factory when ready.');
  assert.equal(flowNoticeText('Thread Flow paused: usage limit'), 'Work item paused: usage limit');
  assert.equal(flowNoticeText('Thread Flow cancelled.'), 'Work item stopped.');
  assert.equal(flowNoticeText('❓ Thread Flow needs your answer (1):\nWhich?'), '❓ Work item needs your answer (1):\nWhich?');
  assert.equal(isEnginePrompt('Otto Thread Flow | Say hello | Blueprint\nScope'), true);
  assert.equal(isEnginePrompt('Fix the Otto Thread Flow | docs'), false);
  assert.equal(flowNoticeText('I read the Thread Flow docs'), 'I read the Thread Flow docs');
});

test('step titles: the engine’s Blueprint reads Plan and checks, a person’s own title stays', () => {
  assert.equal(flowStepWord('My step'), 'My step');
  const same = [{ title: 'Build' }];
  assert.equal(withStepWords(same), same);
  assert.deepEqual(withStepWords([{ title: 'Blueprint', id: 's' }]), [{ title: 'Plan and checks', id: 's' }]);
});

test('only a run’s own agent rows are renamed; a closed agent that finished is done', () => {
  const { readableTitle } = loadSource(new URL('../src/modules/threads/runtime/runtimeThreadStatus.ts', import.meta.url), {
    '../../../lib/flowWords.ts': { agentThreadTitle }, '../../../lib/providerRegistry.ts': {}, './childThreads': {},
  });
  assert.equal(readableTitle({ title: 'Blueprint · task-list', meta: { source: 'thread_flow' } }).title, 'Plan and checks');
  const mine = { title: 'Blueprint · task-list', meta: {} };
  assert.equal(readableTitle(mine), mine);
  assert.equal(childThreadStatusOf('closed', 'completed'), 'done');
  assert.equal(childThreadStatusOf('closed'), 'stopped');
});

test('a new thread from a run’s agent starts in the run’s repository, never in Otto’s folder', async () => {
  const runs: Record<string, string> = { r1: '/code/api', r2: '/d/otto-runs/thread-flow-worktrees/r9/t' };
  const { projectFolder } = loadSource(new URL('../src/modules/threads/projectFolder.ts', import.meta.url), {
    '../../lib/api/thread-flows': { getFlowRun: async (id: string) => { if (!runs[id]) throw new Error('404'); return { run: { cwd: runs[id] } }; } },
    '../../lib/flowWorktree': { flowRunOfPath, isOttoWorktree },
  });
  const tree = (run: string) => `/d/otto-runs/thread-flow-worktrees/${run}/t1`;
  assert.equal(await projectFolder('/code/web'), '/code/web');
  assert.equal(await projectFolder(tree('r1')), '/code/api');
  assert.equal(await projectFolder(tree('r2')), null);
  assert.equal(await projectFolder(tree('gone')), null);
  assert.equal(await projectFolder('/d/scheduled/s1/worktrees/x'), null);
});
