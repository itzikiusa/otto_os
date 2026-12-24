// One model of the IDE's tool panels: which are offered, what their tabs say, and the menu that
// adds or hides them. The workbench's bottom row (editor/IdeStatusStrip) and a phone's Tools
// pane (IdeBottomDock) draw the same list.

import type { Snippet } from 'svelte';
import type { TabItem } from '../../lib/components/Tabs.svelte';
import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
import { ideDbWatch } from './dbwatch/ideDbWatchState.svelte';
import { ideDockPrefs } from './debug/ideDockPrefs.svelte';
import { ideDevices } from './devices/ideDevicesState.svelte';
import { ideGit } from './git/ideGitController.svelte';
import { isGoProject } from './goopt/ideGoOptModel';
import { IDE_DOCK_ON_DEMAND, ideDockOrder, ideDockTabMemory, ideDockTabVisible } from './ideDockTabs.svelte';
import { ideDockDetail } from './ideDockTitle';
import { ide, type IdeBottomTab } from './ideStore.svelte';
import { ideFindInPath } from './search/ideFindInPathState.svelte';
import { projectSecurity } from './security/projectSecurity.svelte';
import { ideLayout } from './shell/ideLayout.svelte';

export type DockTab = IdeBottomTab | 'git';

class IdeDockModel {
  /** The open panel takes most of the column. */
  maximized = $state(false);
  /** The open panel's own controls at the end of its title row. */
  titleTools = $state.raw<Snippet | null>(null);

  readonly active: DockTab = $derived(ide.activeBottomTab as DockTab);

  private readonly debugCount = $derived.by((): string | number | undefined => {
    const st = ide.activeDebug?.state;
    if (st === 'paused') return 'paused';
    if (st === 'running' || st === 'starting') return 'live';
    return ide.allBreakpoints.length || undefined;
  });

  private readonly runCount = $derived.by((): string | number | undefined => {
    const r = ide.activeRun;
    if (!r) return undefined;
    if (r.status === 'running') return 'live';
    if (r.tests.length > 0) {
      const failed = r.tests.filter((t) => t.status === 'failed').length;
      const passed = r.tests.filter((t) => t.status === 'passed').length;
      return failed > 0 ? `${failed} failed` : `${passed}/${r.tests.length}`;
    }
    return r.status;
  });

  // Go Optimization is offered for Go projects only.
  private readonly goProject = $derived(isGoProject(ide.treeRootEntries.map((e) => e.name), ide.activePath));

  readonly all: readonly TabItem<DockTab>[] = $derived(ideDockOrder<TabItem<DockTab>>([
    { id: 'debug', label: 'Debug', icon: 'bug', count: this.debugCount, testid: 'ide-tab-debug' },
    { id: 'run', label: 'Run', icon: 'play', count: this.runCount, testid: 'ide-tab-run' },
    { id: 'services', label: 'Services', icon: 'server', testid: 'ide-tab-services' },
    { id: 'git', label: 'Git', icon: 'branch', count: ideGit.totalChangeCount || undefined, testid: 'ide-dock-tab-git' },
    { id: 'problems', label: 'Problems', icon: 'warning', count: ide.problems.length + projectSecurity.problems.length || undefined, testid: 'ide-tab-problems' },
    { id: 'usages', label: 'Usages', icon: 'search', count: ide.usages.length || undefined, testid: 'ide-tab-usages' },
    { id: 'find', label: 'Find', icon: 'search', count: ideFindInPath.results.length || undefined, testid: 'ide-tab-find' },
    { id: 'dbwatch', label: 'DB Watch', icon: 'db', count: ideDbWatch.changeBadgeCount, testid: 'ide-tab-dbwatch' },
    { id: 'devices', label: 'Devices', icon: 'phone', count: ideDevices.bootedDevices.length || undefined, testid: 'ide-tab-devices' },
    { id: 'terminal', label: 'Terminal', icon: 'terminal', testid: 'ide-tab-terminal' },
    { id: 'console', label: 'Python Console', icon: 'code', testid: 'ide-tab-console' },
    { id: 'sql', label: 'SQL', icon: 'db', testid: 'ide-tab-sql' },
    { id: 'macro', label: 'Macro Expansion', icon: 'code', testid: 'ide-tab-macro' },
    ...(this.goProject ? [{ id: 'goopt' as const, label: 'Go Optimization', icon: 'gauge' as const, testid: 'ide-tab-goopt' }] : []),
  ]));

  readonly tabs: readonly TabItem<DockTab>[] = $derived(
    this.all.filter(
      // A live-session guest follows the host's debugger; its other tools have no guest routes.
      (t) => (!ide.collabIsGuest || t.id === 'debug') && (t.id === this.active || this.isShown(t.id)),
    ),
  );

  /** The open panel's title row. */
  readonly title: { name: string; detail: string } = $derived.by(() => {
    const tab = this.all.find((t) => t.id === this.active);
    return { name: tab?.id === 'run' ? 'Run & tests' : (tab?.label ?? ''), detail: tab ? ideDockDetail(tab.id, tab.count) : '' };
  });

  /** Does an on-demand tool hold something right now (a session, a result, an armed watch)? */
  private hasContent(id: DockTab): boolean {
    if (id === 'debug') return Boolean(ide.activeDebug);
    if (id === 'usages') return ide.usages.length > 0 || ide.usagesLoading;
    if (id === 'find') return ideFindInPath.results.length > 0 || ideFindInPath.query.length > 0;
    if (id === 'dbwatch') return Boolean(ideDbWatch.watch || ideDbWatch.pendingTarget || ideDbWatch.prodWaiting);
    if (id === 'devices') return ideDevices.hasMobileContext;
    if (id === 'services' || id === 'console' || id === 'sql' || id === 'macro' || id === 'goopt') return false;
    return true;
  }

  private isShown(id: DockTab): boolean {
    return ideDockTabVisible(id, {
      hidden: ideDockPrefs.hiddenDockTabs,
      shown: ideDockTabMemory.shown,
      used: ideDockTabMemory.used,
      hasContent: this.hasContent(id),
      active: false,
    });
  }

  /** Open a panel. A phone's Tools pane never writes the workbench's "dock open" preference. */
  readonly select = (id: DockTab): void => {
    if (ideLayout.stack) ide.activeBottomTab = id as IdeBottomTab;
    else ide.openBottomTab(id as IdeBottomTab);
  };

  private hide(id: DockTab): void {
    if (IDE_DOCK_ON_DEMAND.includes(id)) ideDockTabMemory.setShown(id, false);
    if (!ideDockPrefs.isDockTabHidden(id)) ideDockPrefs.toggleDockTabHidden(id, this.all.map((t) => t.id));
    if (this.active !== id) return;
    const next = this.all.find((t) => t.id !== id && this.isShown(t.id));
    if (!next) return;
    // Hiding the current one of a closed dock must not open it.
    if (ide.bottomDockOpen) this.select(next.id);
    else ide.activeBottomTab = next.id as IdeBottomTab;
  }

  private show(id: DockTab): void {
    ideDockPrefs.ensureDockTabVisible(id);
    if (IDE_DOCK_ON_DEMAND.includes(id)) ideDockTabMemory.setShown(id, true);
    this.select(id);
  }

  /** Every panel, ticked when it is on the row: a new one opens and stays, unticking hides it
   *  until it is opened again. */
  readonly openMenu = (e: MouseEvent): void => {
    const items: MenuItem[] = this.all.map((t) => {
      const visible = t.id === this.active || this.isShown(t.id);
      return { label: t.label, checked: visible, action: () => (visible ? this.hide(t.id) : this.show(t.id)) };
    });
    items.push({ separator: true });
    if (!ideLayout.stack) {
      items.push({
        label: this.maximized ? 'Restore dock height' : 'Maximize dock height',
        icon: this.maximized ? 'minimize' : 'maximize',
        action: () => {
          ide.toggleBottomDock(true);
          this.maximized = !this.maximized;
        },
      });
    }
    items.push({
      label: 'Reset visible tabs',
      icon: 'refresh',
      disabled: ideDockPrefs.hiddenDockTabs.length === 0 && ideDockTabMemory.shown.length === 0,
      action: () => {
        ideDockPrefs.resetDockTabs();
        ideDockTabMemory.reset();
      },
    });
    ctxMenu.show(e, items);
  };
}

export const ideDockModel = new IdeDockModel();
