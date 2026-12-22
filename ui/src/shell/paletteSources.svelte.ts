// The shell's ⌘K palette sources (architecture-2-05): the core verbs, Go-to
// <module>, the current page's Favorites toggle, Settings sections, Help
// guides, workspaces, sessions, repositories and connections. Moved out of
// App.svelte, which keeps the focused session's verbs (beside the dialogs they
// open), layout and the state it renders. `installShell`
// (./installShell.svelte.ts) installs these once from App's onMount. Each
// source is its own effect, so one source's reads never re-register another's.

import { lookDescriptions } from '../lib/workspaceLookDescriptions';
import { workspaceLooks } from '../lib/workspaceLooks';
import { untrack } from 'svelte';
import { slackSend } from '../lib/slackSend.svelte';
import { registry } from '../lib/commands.svelte';
import { focusSessionCommands, listedSession, sessionFolder, sessionFolderCommand } from '../lib/paletteSessions';
import { BUILTIN_PAGES, activeNavId, availableModules, builtinEnabled, goToEntries, moduleLabel } from '../lib/sidebar';
import { availableSections, movedSections, groupLabel as settingsGroupLabel, SETTING_LINKS, SETTING_LINK_EVENT } from '../modules/settings/sections';
import { loadConnectionCommands } from '../modules/connections/paletteCommands';
import { repoCommands } from './paletteSources/repos';
import { plugins } from '../lib/stores/plugins.svelte';
import { router } from '../lib/router.svelte';
import { ui, isDesktopApp } from '../lib/stores/ui.svelte';
import { RIGHT_TABS, SIDE_PANEL } from '../lib/rightTabs';
import { rightPanel } from '../lib/stores/rightPanel.svelte';
import { isEmbedded, openPopout, currentRoute } from '../lib/desktop';
import { visibleOnThisDevice, ws } from '../lib/stores/workspace.svelte';
import { git } from '../lib/stores/git.svelte';
import { auth } from '../lib/stores/auth.svelte';
import { toasts } from '../lib/toast.svelte';
import { toastError } from '../lib/toastError';
import { startSnip } from '../lib/snip';
import { keepAwake } from '../lib/keepAwake.svelte';
import { taskPicker } from '../lib/taskTargets.svelte';
import { triage } from './triage.svelte';
import { lightMode, lightRouteAllowed } from '../lib/lightMode.svelte';
import { viewport } from '../lib/stores/viewport.svelte';
import { composerTraceOn, toggleComposerTrace } from '../lib/composerTrace';

/** What the sources need from the app root (its local state and helpers). */
export interface PaletteDeps {
  /** The routed module ('agents' for the root route), read at run time. */
  moduleName: () => string;
  openShortcuts: () => void;
  updateAllCLIs: () => Promise<void>;
}

/** Register every shell palette source; returns the teardown (unregisters all). */
export function installPaletteSources(deps: PaletteDeps): () => void {
  return $effect.root(() => {
    // ---- palette commands: core ----
    $effect(() => {
      const unreg = registry.register('core', [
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
      ]);
      return unreg;
    });

    // ---- palette commands: keep awake (desktop shell, keep_awake.rs) ----
    $effect(() => {
      if (!isDesktopApp) return;
      keepAwake.init();
      const k = 'awake caffeinate sleep display idle prevent';
      const keep = (id: string, title: string, minutes: number | null, more = '') =>
        ({ id: `keep-awake.${id}`, title, group: 'Tools', keywords: `${k} ${more}`.trim(), run: () => void keepAwake.start(minutes) });
      return registry.register('keep-awake', [
        keep('15', 'Keep awake for 15 minutes', 15),
        keep('60', 'Keep awake for 1 hour', 60),
        keep('120', 'Keep awake for 2 hours', 120),
        { id: 'keep-awake.custom', title: 'Keep awake for a custom time…', group: 'Tools', keywords: k, run: () => void keepAwake.promptCustom() },
        keep('on', 'Keep awake indefinitely', null, 'indefinitely forever infinite until'),
        ...(keepAwake.state.active ? [{ id: 'keep-awake.off', title: 'Stop keeping awake', group: 'Tools', keywords: `${k} turn off cancel`, run: () => void keepAwake.stop() }] : []),
      ]);
    });

    // ---- palette commands: Go to <module> ----
    // Derived from the sidebar registry (RBAC-filtered + permitted plugins), so
    // every module is reachable by ⌘K and the list can never drift from the
    // sidebar. Hidden modules are included on purpose — ⌘K is the way back to
    // one you've hidden. The sidebar section shows as secondary text. The
    // phone's light version narrows it to its five (availableModules' scope).
    $effect(() => {
      const pluginEntries = plugins.navigation((slug) => auth.canPlugin(slug, 'view'));
      const mods = availableModules((f) => auth.can(f, 'view'), pluginEntries);
      // Modules + the routes without a sidebar row (Brokers, Canvas, Help) — one
      // derivation shared with the floating bar (lib/sidebar.ts goToEntries).
      return registry.register(
        'nav',
        goToEntries(mods).map((e) => ({
          id: e.id,
          title: e.title,
          group: 'Navigate',
          detail: e.detail,
          keywords: e.keywords,
          run: () => (e.viaModule ? router.openModule(e.route) : router.go(e.route)),
        })),
      );
    });

    // ---- palette commands: Factory ----
    // From any page; Factory registers its own fuller set while it is open.
    $effect(() => {
      if (deps.moduleName() === 'factory' || lightMode.active || !auth.can('agents', 'view')) return;
      return registry.register('factory-anywhere', [
        ...(auth.can('agents', 'edit') ? [{ id: 'factory.new', title: 'New work item…', group: 'Factory', keywords: 'factory create feature bug build agents', run: () => router.go('factory/new') }] : []),
        { id: 'factory.flows', title: 'Show Factory flows', group: 'Factory', keywords: 'factory flow library steps models custom shortcut', run: () => router.go('factory/flows') },
        { id: 'factory.settings', title: 'Factory settings', group: 'Factory', keywords: 'factory limits parallel models defaults repositories folders', run: () => router.go('factory/settings') },
      ]);
    });

    // ---- palette commands: mobile & tablet light version ----
    // Available on phones, tablets, and touch devices (lib/lightMode.svelte.ts).
    $effect(() => {
      if (!lightMode.available) return;
      const on = lightMode.active;
      return registry.register('light', [
        {
          id: 'core.light-version',
          title: on ? 'Show the full app' : 'Use the light version',
          group: 'View',
          detail: on ? 'Every module' : 'Threads, Connections, Git, API, Usage',
          keywords: 'light lite version phone tablet mobile full app modules simple',
          run: () => void lightMode.set(!on),
        },
        // The phone composer's on-device trace (lib/composerTrace.ts); reloads the page.
        {
          id: 'core.composer-trace',
          title: composerTraceOn() ? 'Turn off the composer trace' : 'Turn on the composer trace',
          group: 'View',
          detail: 'Diagnostics on this device',
          keywords: 'debug trace composer jump scroll keyboard caret diagnostics phone',
          run: toggleComposerTrace,
        },
      ]);
    });

    // ---- palette commands: Favorites (the current page) ----
    // One toggle for the sidebar entry the current route highlights — "Add Git
    // to Favorites" / "Remove Git from Favorites" — only on a page that has a
    // sidebar entry the user can see (not Settings / Help).
    $effect(() => {
      const id = activeNavId(router.parts);
      const pluginEntries = plugins.navigation((slug) => auth.canPlugin(slug, 'view'));
      const m = availableModules((f) => auth.can(f, 'view'), pluginEntries).find((x) => x.id === id);
      if (!m) return;
      const fav = ui.sidebarFavorites.includes(m.id);
      return registry.register('favorites', [
        {
          id: 'core.toggle-favorite',
          title: fav ? `Remove ${m.label} from Favorites` : `Add ${m.label} to Favorites`,
          group: 'View',
          detail: 'Sidebar',
          keywords: 'favorite favourite star pin sidebar current page unfavorite', // UK search synonym; ui-guards: allow
          run: () => ui.toggleSidebarFavorite(m.id),
        },
      ]);
    });

    // ---- palette commands: Settings sections ----
    // One "Settings: <section>" per section the role can open, generated from
    // the Settings registry (modules/settings/sections.ts) the same way Go-to
    // commands come from the sidebar — a new section is ⌘K-reachable for free.
    $effect(() => {
      const sections = availableSections(auth);
      const sectionIds = new Set(sections.map((s) => s.id));
      return registry.register(
        'settings',
        sections.map((s) => ({
          id: `settings.${s.id}`,
          title: `Go to ${s.label} settings`,
          group: 'Settings',
          detail: settingsGroupLabel(s.group),
          keywords: `settings preferences ${s.id.replace(/-/g, ' ')} ${s.keywords ?? ''}`,
          run: () => router.go(`settings/${s.id}`),
        })).concat(
          SETTING_LINKS.filter((link) => sectionIds.has(link.section)).map((link) => ({
            id: `settings.${link.section}.${link.id}`,
            title: `Go to ${link.label} settings`,
            group: 'Settings',
            detail: 'Appearance',
            keywords: 'settings preferences ' + link.aliases.join(' '),
            run: () => {
              // An open Settings editor can show the controls in place
              // without closing its current form or discarding a draft.
              const event = new CustomEvent(SETTING_LINK_EVENT, { detail: link.id, cancelable: true });
              if (window.dispatchEvent(event)) router.go(`settings/${link.section}/${link.id}`);
            },
          })),
          // Sections that moved out of Settings keep a ⌘K entry at their new home
          // (not in the phone's light version when that home is a module it hides).
          movedSections(auth).filter((s) => !lightMode.active || lightRouteAllowed((s.movedTo ?? 'skills-eval').split('/')[0])).map((s) => ({
            id: `settings.${s.id}`,
            title: `Go to ${s.movedLabel ?? s.label}`,
            group: 'Settings',
            detail: 'Moved from Settings',
            keywords: `settings ${s.label} ${s.keywords ?? ''}`,
            run: () => router.go(s.movedTo ?? 'skills-eval'),
          })),
        ),
      );
    });

    // ---- palette commands: Help guides ----
    // One "Guide: <title>" per README in modules/help/sections, so any guide is
    // ⌘K away from anywhere in the app. Only the guide index (titles,
    // summaries, shortcuts — no guide text) is fetched after the shell mounts.
    $effect(() => {
      let unreg: (() => void) | null = null;
      let stopped = false;
      // Read activation synchronously so toggles rebuild the lazy guide list.
      const disabled = new Set([...BUILTIN_PAGES.keys()].filter((id) => !builtinEnabled(id)));
      void import('../modules/help/sectionsIndex').then(({ GUIDE_INDEX: GUIDES }) => {
        if (stopped) return;
        unreg = registry.register(
          'guides',
          GUIDES.filter((g) => !disabled.has(g.id)).map((g) => ({
            id: `help.guide.${g.id}`,
            title: `Open the ${g.title} guide`,
            group: 'Help',
            detail: g.group,
            keywords: `help guide readme docs ${g.id.replace(/-/g, ' ')} ${g.summary} ${g.shortcuts.join(' ')}`,
            run: () => router.go(`walkthroughs/${g.id}`),
          })),
        );
      }, () => {});
      return () => {
        stopped = true;
        unreg?.();
      };
    });

    $effect(() => {
      const user = auth.me?.id;
      const workspace = ws.current?.id;
      if (!user || !workspace || isEmbedded) return;
      return registry.register('workspace-tasks', [{
        id: 'core.workspace-tasks', title: 'Workspace tasks…', group: 'Session',
        detail: 'Save or resume work',
        keywords: 'save to task link return resume context bookmark switch project story session file',
        run: () => {
          if (user === auth.me?.id && workspace === ws.current?.id) taskPicker.scope = { user, workspace };
        },
      }]);
    });

    // Don't read task storage on startup. One registration covers both
    // command hosts and refreshes after edits here or in another window.
    $effect(() => {
      const user = auth.me?.id, workspace = ws.current?.id;
      if (!registry.wanted || isEmbedded || !user || !workspace) return;
      void taskPicker.revision;
      void auth.capabilities;
      void lightMode.active;
      let stopped = false;
      let unregister: (() => void) | undefined;
      void import('./paletteSources/tasks').then(({ commandsForTasks }) => {
        if (!stopped) unregister = registry.register('saved-tasks', commandsForTasks({ user, workspace }));
      }, () => {});
      const refresh = (event: StorageEvent) => {
        if (!event.key || event.key.startsWith('otto.tasks.v1.')) taskPicker.revision++;
      };
      window.addEventListener('storage', refresh);
      return () => {
        stopped = true;
        unregister?.();
        window.removeEventListener('storage', refresh);
      };
    });

    // ---- palette commands: workspaces ----
    $effect(() => {
      const unreg = registry.register(
        'workspaces',
        ws.workspaces.map((w) => ({
          id: `ws.${w.id}`,
          title: `Switch to workspace ${w.name}`,
          group: 'Session',
          keywords: w.root_path,
          run: () => void ws.select(w.id),
        })),
      );
      return unreg;
    });

    // ---- palette commands: sessions ----
    // Only what the commands show: a `session_status` flip (every few seconds
    // per working agent) rewrites ws.sessions but must not re-register the set
    // (and re-rank the ⌘K bar).
    const sessionCmdKey = $derived(
      ws.sessions.map((s) => (!listedSession(s) || !visibleOnThisDevice(s) ? '' : `${s.id}\u0001${s.title}\u0001${s.provider}\u0001${s.kind}\u0001${s.cwd}\u0001${s.connection_id}`)).join('\u0002'),
    );
    $effect(() => {
      void sessionCmdKey;
      // Archived sessions are parked (restore them from the sidebar's Archived
      // list); "Focus" on one opened a dead tab. Same rule as the ⌥Space bar.
      const list = untrack(() => ws.sessions);
      const active = ws.activeSessionId;
      const unreg = registry.register(
        'sessions',
        focusSessionCommands(list.filter(s => listedSession(s) && visibleOnThisDevice(s)), s => ws.navigateToSession(s.id), active),
      );
      return unreg;
    });

    // Keep the focused Agents pane available when the user switches modules.
    // No lookup or discovery request: Git can only point to a known repo.
    const folder = $derived(ws.activeSession && visibleOnThisDevice(ws.activeSession) ? sessionFolder(ws.activeSession) : null);
    const workspace = $derived(ws.activeSession?.workspace_id ?? null);
    $effect(() => {
      const id = ws.activeSessionId;
      if (!folder || !id || !auth.can('agents', 'view') || lightMode.active) return;
      return registry.register('session-folder', [sessionFolderCommand(id, folder, (path) => router.go(path))]);
    });

    // ---- palette commands: repos ("open repo <name>") ----
    // The Git view retains its last good list during a workspace switch.
    // Do not offer those commands while the new list is still loading.
    const workspaceRepos = $derived.by(() => {
      const id = ws.currentId;
      return id && auth.can('git', 'view') ? git.repos.filter(r => r.workspace_id === id) : [];
    });
    $effect(() => registry.register('repos', repoCommands(
      workspaceRepos, (route) => router.go(route),
      workspace === ws.currentId ? folder : null, workspace,
    )));

    // ---- palette commands: connections ("connect <name>") ----
    // Fetched only once ⌘K / the floating bar has been opened in this document
    // (perf F8) — every boot and workspace switch used to pay for the list.
    $effect(() => {
      const wsId = ws.currentId;
      // The side pane's palette is the window's (its commands are mirrored).
      if (!wsId || isEmbedded || !registry.wanted) return;
      let canceled = false;
      let unreg: (() => void) | null = null;
      void loadConnectionCommands(wsId)
        .then((cmds) => {
          if (!canceled) unreg = registry.register('connection-names', cmds);
        })
        .catch(() => {});
      return () => {
        canceled = true;
        unreg?.();
      };
    });
  });
}
