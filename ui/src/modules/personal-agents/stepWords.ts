// A thread's running step in words that can stand alone ("Running cargo test").
// Loaded with the first live step (agentDoing.svelte.ts): an idle page never
// needs it. Pure.
import type { TurnItem } from '../../lib/api/types';
import { workingOn } from '../../lib/sessionRow.ts';

/** A tool's own title says more than "using a tool". Null for a step that says
 *  nothing about the work. */
export function stepWords(item: TurnItem): string | null {
  const title = item.type === 'dynamic_tool' ? (item.title ?? '').trim().split('\n')[0].trim() : '';
  const words = title.length > 80 ? `${title.slice(0, 79).trimEnd()}…` : title || workingOn(item);
  return words ? words[0].toUpperCase() + words.slice(1) : null;
}
