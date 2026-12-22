// Shell-owned stores: imported statically (the sidebar, status bar and session
// view read them from the first frame), so these routes never lazy-load.
import { ws } from '../../stores/workspace.svelte';
import { noteRuntimeWaiting } from '../../stores/runtimeAttention.svelte';
import { runtimeWorking } from '../../stores/runtimeWorking.svelte';
import { notifications } from '../../stores/notifications.svelte';
import { activity } from '../../stores/activity.svelte';
import { transcript } from '../../stores/transcript.svelte';
import { git } from '../../stores/git.svelte';
import { uiControl } from '../../stores/uiControl.svelte';
import { secretRequests } from '../../stores/secretRequests.svelte';
import type { EventOf, EventRoutes } from './types';

let notifTimer: ReturnType<typeof setTimeout> | null = null;
function scheduleNotificationsReload(): void {
  if (notifTimer !== null) clearTimeout(notifTimer);
  notifTimer = setTimeout(() => { notifTimer = null; void notifications.load(); }, 250);
}

/** The workspace store's own events (`ws.applyEvent` switches on them). */
const toWorkspace = (ev: EventOf<'session_status' | 'session_agents' | 'session_created' | 'session_archive_changed' | 'session_renamed' | 'session_attention' | 'notice'>): void => {
  ws.applyEvent(ev);
};

type TranscriptEvent = EventOf<'transcript_appended' | 'transcript_live' | 'artifact_added'>;
/** Conversation view: live tail deltas (+ artifact chips) for the open
 *  session's chat. The activity store also takes the artifact event (Outputs panel). */
const toTranscript = (ev: TranscriptEvent, rawBytes?: number): void => {
  transcript.applyEvent(ev, rawBytes);
  if (ev.type === 'artifact_added') activity.applyEvent(ev);
};

const toActivity = (ev: EventOf<'trail_appended' | 'tasks_updated'>): void => {
  activity.applyEvent(ev);
};

export const shellRoutes: EventRoutes = {
  // Owner-scoped invalidation from another window or a reminder handoff.
  // Trailing-debounced (250 ms) so bursty updates fire one reload.
  notifications_changed: () => { scheduleNotificationsReload(); },
  notification: (ev) => {
    notifications.ingest(ev.notice);
    // A "waiting"/blocked notice (Claude's Notification hook) means a session
    // is blocked on the operator — raise the sticky "needs you" flag, distinct
    // from plain idle. Keyed off the stable source_key.
    const n = ev.notice;
    if (n.source_key?.endsWith(':waiting') && n.severity !== 'info' && n.action?.type === 'open_session') {
      const at = Date.parse(n.created_at);
      ws.markNeedsYou(n.action.session_id, { noticeAt: Number.isFinite(at) ? at : undefined });
    }
  },
  session_status: toWorkspace,
  session_agents: toWorkspace,
  session_created: toWorkspace,
  session_archive_changed: toWorkspace,
  session_renamed: toWorkspace,
  session_attention: toWorkspace,
  // Runtime threads raise / lower "needs you" like a PTY session's prompt, and
  // count in "N working" like one.
  agent_runtime_event: ({ event: e }) => {
    runtimeWorking.applyEvent(e);
    if (e.type === 'session.closed' || e.type === 'session.deleted' || e.type === 'turn.terminal') {
      noteRuntimeWaiting(e.session_id, false);
      if (ws.needsYou[e.session_id]) ws.clearNeedsYou(e.session_id);
      return;
    }
    if (e.type !== 'provider_session.updated') return;
    const waiting = e.provider_session.status === 'waiting';
    noteRuntimeWaiting(e.session_id, waiting);
    if (waiting) ws.markNeedsYou(e.session_id);
    else if (ws.needsYou[e.session_id]) ws.clearNeedsYou(e.session_id);
  },
  notice: toWorkspace,
  // The UI-control grant lives in session meta; a removed session drops its prompt.
  session_meta_updated: (ev) => {
    uiControl.applyEvent(ev);
    ws.applyEvent(ev);
  },
  session_removed: (ev) => {
    activity.forget(ev.session_id);
    uiControl.applyEvent(ev);
    ws.applyEvent(ev);
  },
  trail_appended: toActivity,
  tasks_updated: toActivity,
  transcript_appended: toTranscript,
  transcript_live: toTranscript,
  artifact_added: toTranscript,
  // An agent asked to drive the UI: the session's pane shows the prompt.
  ui_control_requested: (ev) => uiControl.applyEvent(ev),
  // A thread's agent asks its owner for a secret: the private card.
  secret_request_updated: (ev) => secretRequests.applyEvent(ev),
  // A watched repo changed on disk: the Git page re-reads its status.
  repo_status_changed: (ev) => git.applyRepoChanged(ev.repo_id, ev.paths, ev.refs),
};
