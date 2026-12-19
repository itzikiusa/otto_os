// Per-device Threads prefs, kept in localStorage and set from Settings ›
// Threads (ThreadsSettings.svelte) and the toolbar ⋯ › View shortcuts
// (threadsPageMenu.ts): what a send does while the agent works (Steer
// where supported by default, or Queue), how many tool calls the timeline
// shows (workLog.ts visibleTools; default all), and where a subagent opens
// (the subagent views read it; default the side panel). The first-message
// delegation preference also applies to sends in other open windows.
import type { MidTurn } from './composerSend';
import type { ToolVisibility } from './workLog';

import { readThreadPrefs, THREAD_PREFS_KEY as KEY } from '../../../lib/threadDelivery.ts';
const TOOLS: readonly ToolVisibility[] = ['all', 'hide-ok', 'none'];

export type SubagentOpenIn = 'panel' | 'main';

class ThreadPrefs {
  midTurn = $state<MidTurn>('steer');
  tools = $state<ToolVisibility>('all');
  subagentIn = $state<SubagentOpenIn>('panel');
  delegationInstructions = $state(true);

  constructor() {
    this.read();
    if (typeof window !== 'undefined') window.addEventListener('storage', (event) => {
      if (event.key === KEY || event.key === null) this.read();
    });
  }

  private read(): void {
    const v = readThreadPrefs();
    this.midTurn = v.midTurn === 'queue' ? 'queue' : 'steer';
    this.tools = TOOLS.includes(v.tools as ToolVisibility) ? v.tools as ToolVisibility : 'all';
    this.subagentIn = v.subagentIn === 'main' ? 'main' : 'panel';
    this.delegationInstructions = v.delegationInstructions !== false;
  }

  setMidTurn(m: MidTurn): void {
    this.midTurn = m;
    this.save();
  }

  setTools(t: ToolVisibility): void {
    this.tools = t;
    this.save();
  }

  setSubagentIn(s: SubagentOpenIn): void {
    this.subagentIn = s;
    this.save();
  }

  setDelegationInstructions(enabled: boolean): void {
    this.delegationInstructions = enabled;
    this.save();
  }

  private save(): void {
    try {
      localStorage.setItem(KEY, JSON.stringify({
        midTurn: this.midTurn, tools: this.tools, subagentIn: this.subagentIn,
        ...(!this.delegationInstructions && { delegationInstructions: false }),
      }));
    } catch {
      /* private mode */
    }
  }
}

export const threadPrefs = new ThreadPrefs();
