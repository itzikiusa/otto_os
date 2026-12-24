// "5 need you": the one number of what waits on the person, for the Now block,
// the Rail's Now button and the status bar. It is Home's count of this
// workspace (lib/navFact.ts); what waits in other workspaces is said beside it,
// never added to it.
import { navFact } from '../lib/navFact';
import { ws } from '../lib/stores/workspace.svelte';
import { triage } from './triage.svelte';
import type { TriageItem } from './triageModel';

export interface NeedsNow {
  here: number;
  elsewhere: number;
  /** "5 need you", "2 need you elsewhere"; '' when nothing waits anywhere. */
  text: string;
  /** The rows behind the text. */
  items: TriageItem[];
}

const need = (n: number): string => (n === 1 ? '1 needs you' : `${n} need you`);

/** Reads reactive stores: call it from a template or `$derived`. */
export function needsNow(): NeedsNow {
  const here = navFact('home')?.count ?? 0;
  const away = (it: TriageItem): boolean => !!it.workspaceId && it.workspaceId !== ws.currentId;
  // Nothing here: whatever the list has (a session without a workspace too).
  const others = here > 0 ? triage.items.filter(away) : triage.items;
  const text = here > 0 ? need(here) : others.length > 0 ? `${need(others.length)} elsewhere` : '';
  return { here, elsewhere: others.length, text, items: here > 0 ? triage.items.filter((it) => !away(it)) : others };
}
