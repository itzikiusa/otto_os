// The words for a flow's work, in one place. The daemon names a flow step, an
// agent ("<step> · <job key>") and a thread's notices in the engine's own
// words, and older threads keep what they were given; these say the same
// things in Factory's words. Text that is not the engine's comes back
// unchanged. Pure (unit/flowWords.test.ts).

/** Engine step titles that read differently in Factory (otto-flows presets.rs). */
const STEPS: Readonly<Record<string, string>> = { Blueprint: 'Plan and checks' };
export const flowStepWord = (title: string): string => STEPS[title] ?? title;

/** The same steps with their titles in Factory's words; the same array when none changes. */
export function withStepWords<T extends { title: string }>(steps: T[]): T[] {
  return steps.some((s) => flowStepWord(s.title) !== s.title) ? steps.map((s) => ({ ...s, title: flowStepWord(s.title) })) : steps;
}

/** An engine job's label as people read it. The engine names a job "<step> ·
 *  <key>" ("Plan & Architecture · planner-0"): a key that says who works reads
 *  as that, any other machine key (ids, digests, rounds) leaves the step. */
export function agentTitle(label: string): string {
  const at = label.indexOf(' · ');
  if (at < 0) return flowStepWord(label);
  const step = flowStepWord(label.slice(0, at));
  const job = label.slice(at + 3).trim();
  const planner = /^planner-(\d+)$/.exec(job);
  if (planner) return `${step} · Planner${planner[1] === '0' ? '' : ` ${Number(planner[1]) + 1}`}`;
  const scanner = /^discovery-\d+-(\d+)$/.exec(job);
  if (scanner) return `${step} · Scanner ${scanner[1]}`;
  const lens = /^lens-\d+-(.+)$/.exec(job);
  if (lens) return `${step} · ${lens[1].replace(/[-_]/g, ' ')}`;
  if (/^(verifier|triage)-/.test(job)) return `${step} · Verifier`;
  return /^\S*[-_:]\S*$/.test(job) ? step : `${step} · ${job}`;
}

/** A run agent's thread title. A thread stands alone in a list, so a task's
 *  agent also says what it does there: "Build · Builder", "Build · Fixer". */
export function agentThreadTitle(title: string): string {
  const m = /^(.+?) · (?:(task)-\S+-(\d+)(?:-skills)?|(review)-\S+-\d+|(fix-tasks|check-fixes)-\d+)$/.exec(title);
  if (!m) return agentTitle(title);
  const who = m[2] ? (m[3] === '0' ? 'Builder' : 'Fixer') : m[4] ? 'Reviewer' : 'Fixer';
  return `${flowStepWord(m[1])} · ${who}`;
}

/** Whether `text` is a prompt the engine wrote: its first line names the run
 *  and the step for the agent, not the work for a person. */
export const isEnginePrompt = (text: string): boolean => text.startsWith('Otto Thread Flow | ');

/** What the engine writes into the thread a run belongs to (otto-flows
 *  service.rs, engine/{agents,review,verify}.rs, executor.rs). Only its own
 *  opening words are matched, so nothing a person or an agent wrote changes. */
const NOTICES: readonly [RegExp, string][] = [
  [/^▶ Thread Flow (?=".*started\.)/, '▶ Work item '],
  [/^✓ Thread Flow completed\./, '✓ Work item done.'],
  [/^✗ Thread Flow failed: /, '✗ Work item failed: '],
  [/^Thread Flow paused(?=[:.])/, 'Work item paused'],
  [/^Thread Flow cancel+ed\./, 'Work item stopped.'],
  [/^Thread Flow started$/, 'Work item started'],
  [/^(⏳ )Thread Flow is waiting /, '$1Work item is waiting '],
  [/^Thread Flow is waiting /, 'Work item is waiting '],
  [/^(❓ )Thread Flow (?=needs your |waits for your )/, '$1Work item '],
];
export function flowNoticeText(message: string): string {
  if (!message.includes('Thread Flow')) return message;
  for (const [from, to] of NOTICES) {
    if (from.test(message)) return message.replace(from, to).replace(/\nResume it from the flow when ready\.$/, '\nContinue it in Factory when ready.');
  }
  return message;
}
