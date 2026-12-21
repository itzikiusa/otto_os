import test from 'node:test';
import assert from 'node:assert/strict';
import { addressedText, channelReview, objectiveGroups } from '../src/modules/personal-agents/channelReview.ts';
import type { AgentRoomMessage, PersonalAgentRun } from '../src/lib/api/types.ts';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

function message(room_id: string, id: string, author_id: string, text: string): AgentRoomMessage {
  return { room_id, id, author_id, author_kind: author_id === 'user' ? 'user' : 'agent', text, created_at: '2026-12-20' };
}

test('the shared six-post chain spans A → B → C twice and resets only on a person in this room', () => {
  const posts = ['A', 'B', 'C', 'A', 'B', 'C'].map((id, i) => message('team', String(i), id, 'review'));
  posts.push(message('elsewhere', 'm7', 'user', 'check'));
  assert.deepEqual(channelReview('team', posts).chain, ['A', 'B', 'C', 'A', 'B', 'C']);
  posts.push(message('team', 'm8', 'user', 'carry on'));
  assert.deepEqual(channelReview('team', posts).chain, []);
});

test('a delayed answer keeps its author, room and requester, ignoring forged and duplicate results', () => {
  const messages = [
    message('alpha', 'a', 'user', addressedText('Mira', 'Build status?')),
    message('beta', 'b', 'Scout', addressedText('Lee', 'Review?')),
    message('alpha', 'x', 'Lee', '[result:a] done: wrong agent'),
    message('beta', 'y', 'Mira', '[result:a] done: wrong room'),
    message('beta', 'z', 'Lee', '[result:b] blocked: Waiting on tests'),
  ];
  assert.deepEqual([...channelReview('alpha', messages).pending.keys()], ['Mira']);
  const beta = channelReview('beta', messages);
  assert.equal(beta.replies.get('z')?.message.author_id, 'Scout');
  assert.equal(beta.requests.get('b')?.result?.status, 'blocked');
  messages.push(message('alpha', 'late', 'Mira', '[result:a] done: Green'));
  messages.push(message('alpha', 'duplicate', 'Mira', '[result:a] done: Another copy'));
  const alpha = channelReview('alpha', messages);
  assert.equal(alpha.pending.size, 0);
  assert.equal(alpha.replies.size, 1);
  assert.equal(alpha.replies.get('late')?.result?.message.author_id, 'Mira');
  assert.equal(alpha.replies.get('late')?.result?.text, 'Green');
  assert.equal(alpha.replies.get('late')?.message.author_id, 'user');
});

test('slow post from alpha never reroutes to beta or clears a new draft', async () => {
  const held = deferred<void>();
  const writes: unknown[][] = [];
  const fixture = componentFunctions(new URL('../src/modules/personal-agents/RoomsView.svelte', import.meta.url), ['send'], {
    selectedId: 'alpha', selected: { members: ['Mira'] }, draft: 'Build status?', drafts: { alpha: 'Build status?', beta: 'Review?' },
    recipients: { alpha: 'Mira', beta: 'Lee' }, sending: {}, sendErrors: {}, addressedText,
    personalAgents: { postMessage: (...args: unknown[]) => { writes.push(args); return writes.length === 1 ? held.promise : Promise.resolve(); } },
  });
  const first = fixture.send();
  fixture.selectedId = 'beta';
  fixture.selected = { members: ['Lee'] };
  fixture.draft = 'Review?';
  fixture.drafts.alpha = 'New question';
  await fixture.send();
  held.resolve();
  await first;
  assert.deepEqual(JSON.parse(JSON.stringify(writes)), [
    ['alpha', '[request:Mira] Build status?', ['Mira']], ['beta', '[request:Lee] Review?', ['Lee']],
  ]);
  assert.equal(fixture.drafts.alpha, 'New question');
  assert.equal(fixture.drafts.beta, '');
});

test('runs group by stable routine and agent, including scheduled and manual triggers', () => {
  const rows = [
    { agent_id: 'Mira', schedule_id: 'build', trigger: 'schedule' },
    { agent_id: 'Lee', schedule_id: 'build', trigger: 'manual' },
    { agent_id: 'Mira', goal_id: 'build', trigger: 'proactive' },
    { agent_id: 'Mira', schedule_id: 'build', trigger: 'manual' },
  ] as PersonalAgentRun[];
  const groups = objectiveGroups(rows, 'Mira');
  assert.deepEqual(groups.get('routine:build')?.map(r => r.trigger), ['schedule', 'manual']);
  assert.equal(groups.get('goal:build')?.length, 1);
});

test('the routine panel identifies personal Slack posts, bot posts and non-Slack delivery separately', () => {
  const panel = componentFunctions(new URL('../src/modules/personal-agents/AgentSidePanel.svelte', import.meta.url), ['routineSender'], {});
  assert.equal(panel.routineSender({deliver:{type:'slack',as:'me'}}), ' · to Slack as you');
  assert.equal(panel.routineSender({deliver:{type:'slack',as:'bot'}}), ' · to Slack as the bot');
  assert.equal(panel.routineSender({deliver:{type:'telegram'}}), '');
  assert.equal(panel.routineSender(undefined), '');
});

test('next check-in uses the earliest future enabled routine, hiding paused and unavailable schedules', () => {
  const view = componentFunctions(new URL('../src/modules/personal-agents/AgentSidePanel.svelte', import.meta.url), ['nextCheckIn'], {
    agent: {enabled:true}, routinesError:null, now: () => Date.parse('2026-12-20T09:00:00Z'),
    nextOf: (s: {at:string}) => s.at, routineLabel: (name:string) => name,
    schedules: [
      {enabled:true,at:'2026-12-20T15:00:00Z',directive:'Beta review'},
      {enabled:false,at:'2026-12-20T10:00:00Z',directive:'Paused review'},
      {enabled:true,at:'2026-12-20T08:00:00Z',directive:'Earlier review'},
      {enabled:true,at:'2026-12-20T11:00:00Z',directive:'Alpha review'},
    ],
  });
  assert.equal(view.nextCheckIn().name, 'Alpha review');
  view.agent.enabled = false;
  assert.equal(view.nextCheckIn(), null);
  view.agent.enabled = true;
  view.routinesError = 'offline';
  assert.equal(view.nextCheckIn(), null);
});

test('reset preview states exactly which notes survive and a delayed confirmation cannot reset the next agent', async () => {
  const pending = deferred<string>();
  let shown = '';
  const panel = componentFunctions(new URL('../src/modules/personal-agents/AgentPage.svelte', import.meta.url), ['resetAgent'], {
    agent: {name:'Mira', id:'alpha'}, agentId:'alpha',
    confirmer:{promptText:(text:string) => {shown=text; return pending.promise;}},
    personalAgentsApi:{reset:assert.fail}, toasts:{error:assert.fail},
  });
  const attempt = panel.resetAgent();
  assert.match(shown,/No learned notes survive/);
  assert.match(shown,/Background context, including facts shared with channels, stays/);
  panel.agentId='beta';
  pending.resolve('Mira');
  await attempt;
});

test('pausing one autonomous routine leaves the other enabled when the response is delayed', async () => {
  const held = deferred<void>();
  const writes: unknown[][] = [];
  const schedules = ['alpha','beta'].map(id=>({id,agent_id:'mira',enabled:true,directive:id,delivery:{type:'slack',channel:id}}));
  const view = componentFunctions(new URL('../src/modules/personal-agents/AgentSidePanel.svelte', import.meta.url), ['toggleRoutine','routineCurrent'], {
    agent:{id:'mira',workspace_id:'studio'}, ws:{currentId:'studio'}, schedules, toasts:{error:assert.fail},
    personalAgents:{updateSchedule:(...args:unknown[])=>{writes.push(args);return held.promise;}},
  });
  const pause = view.toggleRoutine(schedules[0]);
  view.agent = {id:'lee',workspace_id:'studio'};
  held.resolve();
  await pause;
  assert.deepEqual(JSON.parse(JSON.stringify(writes)),[['mira','alpha',{enabled:false}]]);
  assert.equal(schedules[1].enabled,true);
});
