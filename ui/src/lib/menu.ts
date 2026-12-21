// Bridges native Rune menu-bar events to in-app actions. The Rust shell emits
// `otto://menu` with the menu item id; the SPA owns all behavior.

import { computerPane } from './stores/computerPane.svelte';
import { ui } from './stores/ui.svelte';
import { ws } from './stores/workspace.svelte';
import { router } from './router.svelte';
import { startSnip } from './snip';
import { keepAwake } from './keepAwake.svelte';
import { selectAllInFocus } from './selectall';
import { installUndoKeyGuard, undoRedoInFocus } from './undoredo';
import { sidePane } from './stores/sidePane.svelte';
import { nativePane } from './nativePane';
import { isEmbedded, isPopout, closePopoutWindow } from './desktop';
import { postToHost } from './embedGuest';
import { dismissTopDialog, keyContext, modalKeyVerdict, pageClaimsAlias } from './keys';
import { sessionVerbsApply } from './stores/sessionScope';
import { updates } from './stores/updates.svelte';

export function handleMenu(id: string): void {
  // The command palette owns its own dialog and doesn't push modalCount.
  // Check overlays before forwarding to a pane or changing the active route.
  const verdict = modalKeyVerdict(id, ui.overlayOpen);
  if (verdict === 'dismiss') return dismissTopDialog();
  if (verdict === 'drop') return;
  // The window's menu while its side-by-side pane has focus: ⌘A / ⌘W / the
  // session items act on that pane (or ⌘W closes it) — not on the main pane
  // behind it. The pane runs the forwarded id through this same function.
  if (sidePane.handleMenu(id)) return;
  if (computerPane.active && ['new-session', 'close-tab', 'session-restart', 'session-kill'].includes(id)) return;
  // Edit ▸ Undo / Redo (⌘Z / ⌘⇧Z): custom items, not the predefined ones —
  // see lib/undoredo.ts. A focused native side view doesn't take these ids,
  // so drop them rather than rewind an edit in the main pane behind it (and
  // before the focus hand-off below, which would move focus off the field).
  if (id === 'undo' || id === 'redo') {
    if (!(sidePane.nativeState && sidePane.focused)) undoRedoInFocus(id);
    return;
  }
  // Window-owned sheets and palettes must receive keyboard focus when the
  // menu was invoked from a native side view (attached or detached).
  if (sidePane.nativeState && sidePane.focused) void nativePane.focus('primary').catch(() => {});
  switch (id) {
    case 'snip':
      // File → Take Snip, and the global shortcut (the Rust handler emits the
      // same menu id to exactly one window — focused, else main).
      void startSnip();
      break;
    case 'keep-awake-custom':
      // The tray's Keep Awake ▸ For a Custom Time… (the shell opened Otto).
      void keepAwake.promptCustom();
      break;
    case 'select-all':
      // Edit ▸ Select All (⌘A). Deliberately NOT a PredefinedMenuItem: the
      // native action selects the rendered DOM, and CodeMirror / xterm only
      // render their viewport, so ⌘A used to grab the visible part of a long
      // document. Select against the model instead.
      selectAllInFocus();
      break;
    case 'settings':
      if (!keyContext.terminalFocused && pageClaimsAlias(',')) break;
      router.go('settings/appearance');
      break;
    case 'new-session':
      if (!keyContext.terminalFocused && pageClaimsAlias('t')) break;
      ui.newSessionOpen = true;
      break;
    case 'new-workspace':
      ui.newWorkspaceOpen = true;
      break;
    case 'close-tab':
      if (!keyContext.terminalFocused && pageClaimsAlias('w')) break;
      // Off the Agents page there is no tab to close: an embedded side-pane
      // asks its host to close the pane, and a pop-out closes itself.
      if (!ws.closeActiveTab()) {
        if (isEmbedded) postToHost({ type: 'close' });
        else void closePopoutWindow();
      }
      break;
    case 'toggle-rail':
      if (!keyContext.terminalFocused && pageClaimsAlias('1')) break;
      ui.toggleRail();
      break;
    case 'toggle-panel':
      ui.toggleRight();
      break;
    case 'zoom-in':
      ui.zoomIn();
      break;
    case 'zoom-out':
      ui.zoomOut();
      break;
    case 'zoom-reset':
      ui.zoomReset();
      break;
    case 'session-restart':
      if (sessionVerbsApply(router.module) && ws.activeSessionId) void ws.requestRestart(ws.activeSessionId);
      break;
    case 'session-kill':
      // "End Session" — the same outcome as closing its tab, so it honours
      // Settings → Appearance "Closing a session tab" (ask / archive /
      // delete). It used to hard-DELETE the session with no confirm.
      // Only on the Agents page: elsewhere the "active" session is hidden
      // behind Git / Vault / Settings and ending it would be a surprise.
      if (sessionVerbsApply(router.module) && ws.activeSessionId) void ws.requestCloseTab(ws.activeSessionId);
      break;
    case 'walkthroughs':
      router.go('walkthroughs');
      break;
    case 'check-updates':
      // Otto ▸ Check for Updates…: the shell brought the main window forward
      // and started the check; its result arrives as `otto://update`.
      updates.openDialog();
      break;
    case 'restart-update':
      // Otto ▸ Restart to Update to <version> (only while one is staged).
      void updates.restartNow();
      break;
  }
}

/** Subscribe to native menu events (Rune only). Returns an unlisten fn.
 *  Listens on THIS webview window (not globally): the shell emits menu ids to
 *  the focused window only, so Cmd+W/Cmd+T act on one window — a global
 *  listener would receive targeted events for every window and re-broadcast
 *  the action (multi-window). */
export async function attachMenuBridge(enableUpdates: boolean): Promise<() => void> {
  // Once per window: the side-by-side pane gets menu items forwarded by its
  // host instead (a second listener would run every item twice), though it
  // still needs the undo key guard so relayed ⌘Z never double-undoes.
  if (!('__OTTO_DESKTOP__' in window)) return () => {};
  if (isEmbedded) return installUndoKeyGuard();
  try {
    // A native menu action can trigger a check before the lazy dialog mounts.
    if (enableUpdates) await updates.init(!isPopout);
    const { getCurrentWebview } = await import('#desktop/webview');
    const unlisten = await getCurrentWebview().listen<string>('otto://menu', (e) =>
      handleMenu(e.payload),
    );
    const unguard = installUndoKeyGuard();
    return () => {
      unguard();
      unlisten();
    };
  } catch {
    return () => {};
  }
}

/**
 * Window-close behavior (Rune).
 *
 * Sessions are owned by the daemon (ottod), which runs under launchd with
 * KeepAlive and persists independently of the app window — exactly like loom's
 * tmux model. Closing the Otto window must therefore just DETACH the viewer and
 * leave agent sessions RUNNING on the daemon, so they can be reattached when the
 * app reopens. We deliberately do NOT terminate sessions on close.
 *
 * (An explicit "Quit & stop all sessions" still exists via the /app/kill-sessions
 * endpoint, e.g. from a menu item, for when the user really wants a clean stop.)
 */
export async function attachCloseHandler(): Promise<() => void> {
  // No-op: let the window close normally; the daemon keeps sessions alive.
  return () => {};
}
