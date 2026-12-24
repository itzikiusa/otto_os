// The words of Home: the headline that answers "what needs me?", the line under
// it, and what a row of the list and of the side column says. Pure, so the
// wording is tested without a page (unit/homeText.test.ts).
import { formatTime, getDateTimeFormat } from '../../lib/intlCache.ts';
import { pluralNoun } from '../../lib/plural.ts';
import type { TodayRow } from './today.svelte';

/** Whether everything that can wait on the person has been read. */
export type NeedsState = 'ready' | 'checking' | 'unchecked';

/** "5 things need you". Never "Nothing needs you" before the sources answered. */
export function needsHeadline(count: number, state: NeedsState): string {
  if (count > 0) return count === 1 ? '1 thing needs you' : `${count} things need you`;
  if (state === 'ready') return 'Nothing needs you';
  return state === 'checking' ? 'Checking what needs you' : 'Couldn’t check what needs you';
}

const SMALL = ['no', 'one', 'two', 'three', 'four', 'five', 'six', 'seven', 'eight', 'nine'];
const words = (n: number, one: string): string => `${SMALL[n] ?? n} ${pluralNoun(n, one)}`;
const cut = (text: string, max: number): string => (text.length > max ? `${text.slice(0, max - 1).trimEnd()}…` : text);

function listed(parts: string[]): string {
  return parts.length < 3 ? parts.join(' and ') : `${parts.slice(0, -1).join(', ')} and ${parts[parts.length - 1]}`;
}

/** "Scout and one workflow are working.": one agent or thread goes by its
 *  name, more of them by their number. '' when nothing works. */
export function workingSentence(rows: readonly Pick<TodayRow, 'id' | 'title'>[]): string {
  const of = (prefix: string) => rows.filter((r) => r.id.startsWith(prefix));
  const agents = of('session:');
  const threads = of('thread:');
  const runs = of('run:');
  const total = agents.length + threads.length + runs.length;
  if (!total) return '';
  const parts: string[] = [];
  if (agents.length) parts.push(agents.length === 1 ? cut(agents[0].title, 40) : words(agents.length, 'agent'));
  if (threads.length) parts.push(threads.length === 1 ? cut(threads[0].title, 40) : words(threads.length, 'thread'));
  if (runs.length) parts.push(total === 1 ? cut(runs[0].title, 40) : words(runs.length, 'workflow'));
  const text = listed(parts);
  return `${text[0].toUpperCase()}${text.slice(1)} ${total === 1 ? 'is' : 'are'} working.`;
}

const place = (row: TodayRow): string => (row.project ? ` in ${row.project}` : '');
const who = (row: TodayRow, name: (provider: string) => string): string =>
  row.provider === 'shell' ? 'Terminal' : row.provider ? name(row.provider) : '';

/** One plain line of an approval's own explanation; anything longer, or raw
 *  arguments, is for the page that reviews it. */
function shortDetail(text: string | null | undefined): string {
  const line = text?.trim() ?? '';
  return line && line.length <= 120 && !/[\n{}]/.test(line) ? line : '';
}

/** What a waiting row is called. `task`: what an agent's thread was asked to do. */
export function needTitle(row: TodayRow, task = ''): string {
  const about = task || row.about;
  if (row.agent) return about ? `${row.agent}: ${about}` : row.agent;
  return row.id.startsWith('run:') && row.word === 'Approval' ? `${row.title} wants to go ahead` : row.title;
}

/** Why it waits, in one line. `ask`: what a thread asks for, once it was read. */
export function needDetail(row: TodayRow, name: (provider: string) => string, ask = ''): string {
  if (row.approval) return [row.approval.server_name || 'Otto', shortDetail(row.approval.detail)].filter(Boolean).join(', ');
  if (row.id.startsWith('run:')) {
    const why = row.word === 'Approval' ? 'waiting' : (row.word ?? 'waiting').toLowerCase();
    if (row.current) return `Workflow, ${why} at ${row.current}`;
    return row.word === 'Approval' ? 'Workflow, waiting for your approval' : `Workflow, ${why}`;
  }
  if (row.id.startsWith('session:')) return `${who(row, name) || 'An agent'} is waiting for your answer${place(row)}`;
  if (row.id.startsWith('thread:')) {
    if (ask) return `Thread, ${ask}`;
    const agent = who(row, name);
    return agent ? `Thread, ${agent} is waiting for your answer${place(row)}` : 'Thread, waiting for your approval or answer';
  }
  return row.detail;
}

/** The time after it: when an approval runs out, else how long it has waited. */
export function needWhen(row: TodayRow, rel: (iso: string, opts?: { compact?: boolean; long?: boolean }) => string): string {
  if (row.approval?.expires_at) return `. Expires ${rel(row.approval.expires_at, { long: true })}`;
  const age = row.at ? rel(row.at, { compact: true, long: true }) : '';
  return age ? `, ${age}` : '';
}

/** The row's one button (an approval brings its own). */
export function needAction(row: TodayRow): string {
  if (row.id.startsWith('session:')) return 'Reply';
  return row.id === 'threads:waiting' ? 'Open' : 'Review';
}

/** The line under a name in "Working": "Step 3 of 8", "Claude in otto_os", and
 *  for a personal agent what it works on. */
export function workingDetail(row: TodayRow, name: (provider: string) => string, task = ''): string {
  if (row.agent) return task || row.about || 'Working';
  if (row.id.startsWith('run:')) {
    return [row.tone === 'warning' ? row.word : '', row.step, row.current].filter(Boolean).join(', ') || 'Workflow';
  }
  const agent = `${who(row, name) || 'Agent'}${place(row)}`;
  return row.id.startsWith('thread:') ? `Thread, ${agent}` : agent;
}

const dayOf = (ms: number): number => new Date(ms).setHours(0, 0, 0, 0);
const clock = (ms: number): string => formatTime(ms, { hour: '2-digit', minute: '2-digit' });

/** "Today 14:00", "Tomorrow 09:00", else the weekday. */
export function dayTime(iso: string, now: number): string {
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return '';
  // Rounded: a day is 23 or 25 hours long when the clocks change.
  const days = Math.round((dayOf(ms) - dayOf(now)) / 86_400_000);
  const day = days === 0 ? 'Today' : days === 1 ? 'Tomorrow' : getDateTimeFormat(undefined, { weekday: 'long' }).format(ms);
  return `${day} ${clock(ms)}`;
}

/** The time of something that happened today, its age when it is older. */
export function clockOrAge(iso: string, now: number, rel: (iso: string, opts?: { long?: boolean }) => string): string {
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return '';
  return dayOf(ms) === dayOf(now) ? clock(ms) : rel(iso, { long: true });
}
