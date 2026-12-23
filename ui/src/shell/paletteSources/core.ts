// ⌘K's core verbs: sessions, panes, the page history, layout, appearance and
// the Side panel's tabs. The source effect (../paletteSources.svelte.ts) loads
// this after the first paint, as nothing shows a command before ⌘K or the
// floating bar opens. It calls the builder inside its effect, so a changed
// role or layout list still rebuilds the set.

import { lookDescriptions } from '../../lib/workspaceLookDescriptions';
import { workspaceLooks } from '../../lib/workspaceLooks';
import type { Command } from '../../lib/commands.svelte';
import { slackSend } from '../../lib/slackSend.svelte';
import { moduleLabel } from '../../lib/sidebar';
import { router } from '../../lib/router.svelte';
import { ui, isDesktopApp } from '../../lib/stores/ui.svelte';
import { RIGHT_TABS, SIDE_PANEL } from '../../lib/rightTabs';
import { rightPanel } from '../../lib/stores/rightPanel.svelte';
import { openPopout, currentRoute } from '../../lib/desktop';
import { ws } from '../../lib/stores/workspace.svelte';
import { auth } from '../../lib/stores/auth.svelte';
import { toasts } from '../../lib/toast.svelte';
import { toastError } from '../../lib/toastError';
import { startSnip } from '../../lib/snip';
import { triage } from '../triage.svelte';
import { viewport } from '../../lib/stores/viewport.svelte';
import type { PaletteDeps } from '../paletteSources.svelte';

export function coreCommands(deps: PaletteDeps): Command[] {
  return [
    { id: 'core.new-session', title: 'New session…', group: 'Session', shortcut: '⌘T', keywords: 'spawn agent terminal claude codex shell', run: () => (ui.newSessionOpen = true) },
    { id: 'core.new-session-scratch', title: 'New session (no workspace)…', group: 'Session', keywords: 'scratch home adhoc workspace-less', run: () => { ui.newSessionScratch = true; ui.newSessionOpen = true; } },
    { id: 'core.ask-otto', title: 'Ask Otto (plain English)', group: 'Session', shortcut: '⌘I', keywords: 'orchestrate natural language command free text', run: () => ui.openPalette('english') },
    { id: 'core.triage', title: 'Open Triage Bar (needs you across workspaces)', group: 'Session', shortcut: '⌘⇧A', keywords: 'triage approvals waiting needs you inbox queue cross workspace', run: () => triage.show() },
    { id: 'core.broadcast', title: 'Broadcast message to sessions…', group: 'Session', shortcut: '⌘⇧B', keywords: 'send message every agent tell all selected', run: () => ui.openBroadcast() },
    { id: 'core.close-tab', title: 'Close tab', group: 'Session', shortcut: '⌘W', run: () => ws.closeActiveTab() },
    { id: 'core.reopen-tab', title: 'Reopen closed tab', group: 'Session', shortcut: '⌘⇧T', keywords: 'restore undo close tab session', run: () => ws.reopenClosedTab() },
    { id: 'core.next-session', title: 'Next session', group: 'Session', shortcut: '⌘]', keywords: 'switch tab forward cycle', run: () => ws.cycleTab(1) },
    { id: 'core.prev-session', title: 'Previous session', group: 'Session', shortcut: '⌘[', keywords: 'switch tab back cycle', run: () => ws.cycleTab(-1) },
    { id: 'core.split-v', title: 'Split vertically', group: 'Pane', shortcut: '⌘D', run: () => ws.split('col') },
    { id: 'core.split-h', title: 'Split horizontally', group: 'Pane', shortcut: '⌘⇧D', run: () => ws.split('row') },
    ...(auth.can('agents', 'edit') ? [{ id: 'core.new-scratch', title: 'New scratch file…', group: 'Tools', keywords: 'scratch scratches workbench note snippet query json markdown sql ide', run: () => router.go('ide?scratches=new') }] : []),
    ...(auth.can('agents', 'view') ? [{ id: 'core.scratch-mockups', title: 'Preview mockups in Scratches', group: 'Tools', keywords: 'html zip folder import review comments ide', run: () => router.go('ide?scratches=mockups') }] : []),
    { id: 'core.new-workspace', title: 'New workspace…', group: 'Session', keywords: 'create new project folder directory', run: () => (ui.newWorkspaceOpen = true) },
    { id: 'core.slack-send', title: 'Send a Slack message as me…', group: 'Tools', keywords: 'slack message dm post channel send as me reviewer bot', run: () => slackSend.open() },
    { id: 'core.update-clis', title: 'Update all CLIs', group: 'Tools', shortcut: '⌘U / ⌘⇧U', keywords: 'upgrade claude codex agy cli version', run: () => void deps.updateAllCLIs() },
    // Snip captures the HOST Mac's screen (a phone / remote browser would wait on a crosshair it can't see) and needs Agents:edit.
    ...(isDesktopApp && auth.can('agents', 'edit') ? [{ id: 'core.snip', title: 'Take a screenshot (snip)', group: 'Tools', shortcut: '⌘⇧S', keywords: 'snip screenshot capture screen region annotate clipboard grab shot', run: () => void startSnip() }] : []),
    { id: 'core.go-settings', title: 'Go to Settings', group: 'Navigate', shortcut: '⌘,', keywords: 'preferences appearance', run: () => router.openModule('settings') },
    { id: 'core.go-back', title: 'Go back', group: 'Navigate', shortcut: '⌘⇧←', keywords: 'previous page history return', run: () => router.back() },
    { id: 'core.go-forward', title: 'Go forward', group: 'Navigate', shortcut: '⌘⇧→', keywords: 'next page history', run: () => router.forward() },
    {
      id: 'core.toggle-rail',
      title: 'Toggle sidebar',
      group: 'View',
      shortcut: '⌘1',
      run: () => {
        if (viewport.navDrawer) ui.navDrawerOpen = !ui.navDrawerOpen;
        else if (viewport.isTablet) viewport.toggleTabletRail(viewport.tabletNavFolded);
        else ui.toggleRail();
      },
    },
    { id: 'core.toggle-right', title: `Toggle ${SIDE_PANEL}`, group: 'View', shortcut: '⌘J', run: () => ui.toggleRight() },
    ...(isDesktopApp ? [{ id: 'core.open-in-window', title: 'Open in new window', group: 'View', keywords: 'pop out popout detach separate native window', run: () => void openPopout(currentRoute(), moduleLabel(deps.moduleName())).catch((e: unknown) => toastError('Couldn’t open window', e)) }] : []),
    { id: 'core.scheme-auto', title: 'Use automatic color scheme (follow system)', group: 'View', keywords: 'color scheme light dark system automatic mode', run: () => ui.setScheme('auto') },
    { id: 'core.scheme-light', title: 'Use light color scheme', group: 'View', keywords: 'color scheme mode day', run: () => ui.setScheme('light') },
    { id: 'core.scheme-dark', title: 'Use dark color scheme', group: 'View', keywords: 'color scheme mode night', run: () => ui.setScheme('dark') },
    { id: 'core.theme-native', title: 'Use Native theme', group: 'View', run: () => ui.setTheme('native') },
    { id: 'core.theme-pro-dark', title: 'Use Pro Dark theme', group: 'View', run: () => ui.setTheme('pro-dark') },
    { id: 'core.theme-warm', title: 'Use Warm theme', group: 'View', run: () => ui.setTheme('warm') },
    // Keep layout search available without replacing the initial keyboard shortcuts.
    ...workspaceLooks.map((look) => ({
      id: `look.${look.id}`, title: `Use ${look.name} layout`, group: 'Appearance',
      keywords: `workspace layout theme design ${lookDescriptions[look.id]}`, run: () => ui.setLook(look),
    })),
    // One "Open <tab> panel" per Side-panel tab (lib/rightTabs.ts). A tab
    // that doesn't exist here (Activity off a session) says so instead.
    ...RIGHT_TABS.map((t) => ({
      id: t.id === 'git' ? 'core.git-panel' : t.id === 'notes' ? 'core.notes' : `core.panel-${t.id}`,
      title: `Open ${t.label} panel`,
      group: 'View',
      detail: SIDE_PANEL,
      keywords: `side session panel right ${t.id}`,
      run: () => {
        if (rightPanel.available(t.id)) ui.openRight(t.id);
        else toasts.info(`${t.label} isn’t available here`, t.sessionOnly ? 'It belongs to an agent session: open one in Agents.' : 'This page already shows it.');
      },
    })),
    { id: 'core.shortcuts', title: 'Show keyboard shortcuts', group: 'Help', shortcut: '?', keywords: 'keys cheat sheet bindings hotkeys', run: deps.openShortcuts },
    { id: 'core.logout', title: 'Sign out', group: 'Tools', keywords: 'log out logout account', run: () => auth.logout() },
  ];
}
