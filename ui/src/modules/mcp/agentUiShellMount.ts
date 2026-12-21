// Reusable shell-wide mount bridge for Agent UI Control safety (OT-24.18 & OT-24.19).
//
// Shared shell (`ui/src/App.svelte`) and `AgentUiControlBar.svelte` can BOTH call
// `mountGlobalAgentUiSafety(...)` safely: `globalAgentUiSafety` is reference-counted
// so only ONE `selectionchange` and ONE `keydown` (Cmd/Ctrl+Shift+Escape) listener
// are ever registered on `document`/`window`.

import { announce } from '../../lib/announce.svelte';
import { uiControl } from '../../lib/stores/uiControl.svelte';
import { toasts } from '../../lib/toast.svelte';
import { toastError } from '../../lib/toastError';
import {
  globalAgentUiSafety,
  readWindowSelectionState,
  reclaimAllDrivenPanes,
  resolveCommandTarget,
  shouldSuspendNavigationForHumanSelection,
  type HumanSelectionState,
  type PaneFocusIntent,
  type ReclaimAllResult,
} from './agentUiControl';
import { mcpCpExtraApi } from './cp-api';

const reclaimListeners = new Set<(res: ReclaimAllResult) => void>();
const intentListeners = new Set<(intent: PaneFocusIntent | null) => void>();
let livePreFocusIntent: PaneFocusIntent | null = null;

/**
 * Publish a pre-focus pane disclosure in the receiving window BEFORE navigation
 * dispatch (OT-24.17), resolving the actual target from `ui_open`/`ui_focus`
 * arguments so it never falls back to `"agents"`.
 */
export function announcePreFocusIntentBeforeDispatch(opts: {
  intentId: string;
  sessionId: string;
  agentName: string;
  toolName: string;
  args?: Record<string, unknown>;
  staticRoute?: string;
}): PaneFocusIntent {
  const target = resolveCommandTarget(opts.toolName, opts.args ?? {}, opts.staticRoute ?? '');
  const intent: PaneFocusIntent = {
    intent_id: opts.intentId,
    session_id: opts.sessionId,
    agent_name: opts.agentName,
    tool_name: opts.toolName,
    target_pane: target.target_pane,
    target_route: target.target_route,
    placement: target.placement,
    action_summary: `${opts.toolName} → ${target.target_route}${target.placement ? ` (${target.placement})` : ''}`,
    will_switch_focus: true,
    decision: 'allowed',
    executed: true,
    reason: `${opts.agentName} intends to control pane '${target.target_pane}' (${target.target_route}) via '${opts.toolName}'.`,
    announced_at: new Date().toISOString(),
  };
  livePreFocusIntent = intent;
  announce(`Agent ${opts.agentName} opening ${target.target_pane} (${target.target_route})`);
  for (const cb of intentListeners) cb(intent);
  return intent;
}

/** Clear the pre-focus disclosure once navigation finishes or is refused (OT-24.17). */
export function clearPreFocusIntent(intentId?: string): void {
  if (intentId && livePreFocusIntent && livePreFocusIntent.intent_id !== intentId) return;
  livePreFocusIntent = null;
  for (const cb of intentListeners) cb(null);
}

export function subscribePreFocusIntent(cb: (intent: PaneFocusIntent | null) => void): () => void {
  intentListeners.add(cb);
  cb(livePreFocusIntent);
  return () => {
    intentListeners.delete(cb);
  };
}

/**
 * Reclaim every agent-driven pane across both the server MCP control guard and
 * the shell's live `uiControl` store (stopping in-flight commands and revoking
 * session grants until granted again).
 */
export async function reclaimAllAgentUiControl(
  extraSessionIds?: Iterable<string>,
): Promise<ReclaimAllResult> {
  const res = await reclaimAllDrivenPanes({
    reclaimOnServer: () => mcpCpExtraApi.reclaimAllPanes(),
    uiControl,
    extraSessionIds,
  });
  toasts.success('Reclaimed pane control', res.summary);
  announce(res.summary);
  for (const cb of reclaimListeners) cb(res);
  return res;
}

/**
 * Synchronous check `uiCommands.ts` or any navigation handler can call right
 * before switching focus: returns `true` when automated navigation must be
 * suspended due to an active human text selection (OT-24.18).
 */
export function isNavigationSuspendedBySelection(
  switchesFocus: boolean,
  pane?: string | null,
): boolean {
  return shouldSuspendNavigationForHumanSelection(
    switchesFocus,
    readWindowSelectionState(pane),
  );
}

/**
 * Install the deduplicated shell-wide `selectionchange` + `Cmd/Ctrl+Shift+Escape`
 * safety listeners. Returns an unmount cleanup function.
 */
export function mountGlobalAgentUiSafety(opts: {
  getActivePane?: () => string;
  getExtraSessionIds?: () => Iterable<string>;
  onSelectionChange?: (state: HumanSelectionState) => void;
  onReclaimed?: (res: ReclaimAllResult) => void;
} = {}): () => void {
  if (opts.onReclaimed) reclaimListeners.add(opts.onReclaimed);
  const unmount = globalAgentUiSafety.mount({
    getActivePane: opts.getActivePane,
    onSelectionChange: opts.onSelectionChange,
    syncSelection: (next) =>
      mcpCpExtraApi
        .setUiSelectionState({
          has_active_selection: next.has_active_selection,
          selection_pane: next.selection_pane ?? opts.getActivePane?.() ?? 'shell',
          selection_length: next.selection_length,
        })
        .catch(() => {}),
    onReclaimShortcut: async () => {
      try {
        await reclaimAllAgentUiControl(opts.getExtraSessionIds?.());
      } catch (e) {
        toastError('Couldn’t reclaim driven panes', e);
      }
    },
  });
  return () => {
    if (opts.onReclaimed) reclaimListeners.delete(opts.onReclaimed);
    unmount();
  };
}
