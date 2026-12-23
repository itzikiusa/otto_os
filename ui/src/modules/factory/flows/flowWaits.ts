// What a run waits for (docs/contracts/api.md "What runs long"): nothing here
// has a time limit, so the words say how long it runs, how long it should take
// and who decided what. Pure, so node:test covers it (unit/flowWaits.test.ts).
import type { AnswerFlowWaitReq, FlowWait, FlowWaitAnswer, FlowWaitWord } from '../../../lib/api/types';
import { formatDuration } from '../../../lib/components/run/runFormat.ts';

const secs = (w: Pick<FlowWait, 'started_at' | 'ended_at'>, now: number): number => Math.max(0, ((w.ended_at ? Date.parse(w.ended_at) : now) - Date.parse(w.started_at)) / 1000);

/** It waits for a person's decision now. */
export const asksYou = (w: FlowWait): boolean => w.asks_person && !w.ended_at;

/** What runs now and is worth a look: every command Otto runs itself, and an
 *  agent's turn or tool once it takes longer than expected (its agent shows
 *  it before that). What asks comes first, then the longest. */
export function longWaits(waits: readonly FlowWait[] | null | undefined, now: number): FlowWait[] {
  return (waits ?? [])
    .filter((w) => !w.ended_at && (w.kind === 'command' || w.asks_person || w.asked_at || w.answers.length > 0 || (w.expected_secs != null && secs(w, now) > w.expected_secs)))
    .sort((a, b) => Number(asksYou(b)) - Number(asksYou(a)) || Date.parse(a.started_at) - Date.parse(b.started_at));
}
/** What is over and was decided about, latest first. */
export const pastWaits = (waits: readonly FlowWait[] | null | undefined): FlowWait[] =>
  (waits ?? []).filter((w) => w.ended_at && w.answers.length > 0).reverse();

const KIND: Record<FlowWait['kind'], string> = { command: 'A check’s command', turn: 'An agent’s turn', tool: 'A command or tool of an agent' };
/** What runs; the daemon leaves it out for who may not open the run's threads. */
export const waitWhat = (w: FlowWait): string => w.what || KIND[w.kind];

export function waitTime(w: FlowWait, now: number): string {
  const expected = w.expected_secs == null ? 'expected time not known' : `expected ${formatDuration(w.expected_secs)}`;
  return `${w.ended_at ? 'Ran' : 'Running'} for ${formatDuration(secs(w, now))}, ${expected}`;
}

const WORD: Record<FlowWaitWord, string> = { wait: 'keep waiting', look: 'look closer', again: 'stop and try again', without: 'go on without it' };
/** "The lead at 7m: keep waiting. The suite is large". `name` knows people by id. */
export function answerLine(a: FlowWaitAnswer, name: (id: string) => string | null): string {
  const who = a.by === 'ai' ? 'The lead' : a.by === 'otto' ? 'Otto' : (name(a.by) ?? 'Another person');
  return `${who} at ${formatDuration(a.elapsed_secs)}: ${WORD[a.word]}${a.how ? `, with “${a.how}”` : ''}${a.reason ? `. ${a.reason}` : ''}`;
}

export type WaitChoice = FlowWaitWord | 'again_how';
/** What a person can decide, as on the item's gate (otto-factory machine.rs `wait_actions`). */
export function waitChoices(w: FlowWait): { id: WaitChoice; label: string; effect: string }[] {
  const agent = w.kind !== 'command';
  return [
    { id: 'wait', label: 'Keep waiting', effect: 'It runs on; Otto asks again later if it still runs' },
    { id: 'look', label: 'Look closer', effect: 'Checks what its processes do, then asks again' },
    { id: 'again', label: 'Stop and try again', effect: agent ? 'Stops it; the agent goes on in the same conversation' : 'Stops it and runs the same command again' },
    ...(agent ? [{ id: 'again_how' as const, label: 'Stop and say what to do…', effect: 'Sends your words to the agent, which does that instead' }] : []),
    ...(w.needed ? [] : [{ id: 'without' as const, label: 'Go on without it', effect: 'Stops it; what it would have shown counts as not verified' }]),
  ];
}
export const waitReq = (id: WaitChoice, how?: string): AnswerFlowWaitReq => (id === 'again_how' ? { word: 'again', how } : { word: id });
