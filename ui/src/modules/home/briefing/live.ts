// What keeps an open Morning briefing current: per source, the events that
// change it and a slow re-read for what no event announces. Everything here is
// a read of the daemon's own data; only `reviews` reaches a remote host (pull
// request lists), and MorningBriefing spaces those reads out further.
import type { LiveEvent } from '../../../lib/live';
import type { BriefingSourceId } from './prefs';

export interface BriefingLive {
  id: BriefingSourceId;
  on: readonly string[];
  /** Which `resource_changed` kinds count. */
  kinds?: readonly string[];
  /** Re-read this often without an event. */
  everyMs: number;
  /** Events re-read at most this often. */
  gapMs: number;
}

// Approvals, work updates, waiting sessions and running workflows come from
// stores that are already live.
export const BRIEFING_LIVE: readonly BriefingLive[] = [
  { id: 'routines', on: ['scheduled_task_run_updated', 'personal_agent_run_updated', 'personal_agent_changed', 'resource_changed'], kinds: ['scheduled_task'], everyMs: 300_000, gapMs: 5_000 },
  { id: 'reviews', on: ['review_changed', 'resource_changed'], kinds: ['repo', 'git_account'], everyMs: 300_000, gapMs: 5_000 },
  // The pins' cached build results: no event, and never a request to Jenkins.
  { id: 'builds', on: ['resource_changed'], kinds: ['jenkins_controller'], everyMs: 60_000, gapMs: 5_000 },
  { id: 'incidents', on: ['k8s_monitor_cycle'], everyMs: 300_000, gapMs: 30_000 },
  { id: 'insights', on: ['insight_ready', 'resource_changed'], kinds: ['insight_report'], everyMs: 300_000, gapMs: 5_000 },
  { id: 'usage', on: ['budget_exceeded'], everyMs: 300_000, gapMs: 30_000 },
];

/** Does this event concern the source, in the workspace on screen? */
export function briefingCue(source: BriefingLive, ev: LiveEvent, workspaceId: string | null): boolean {
  if (ev.type === 'resource_changed' && !source.kinds?.includes(String(ev.kind))) return false;
  return typeof ev.workspace_id !== 'string' || ev.workspace_id === workspaceId;
}
