import { untrack } from 'svelte';
import { registry, type Command } from '../lib/commands.svelte';
import { groupLabel, type SidebarModule } from '../lib/sidebar';
import { sidePane } from '../lib/stores/sidePane.svelte';
import { paneWindowAction, showPaneDisplays } from '../lib/nativePaneMenu';
import { windowId } from '../lib/win';
import { windowLocations } from './windowLocations';
import { router } from '../lib/router.svelte';
import { ui } from '../lib/stores/ui.svelte';
import { barStore } from '../lib/stores/bar.svelte';
import { isEmbedded, isPopout, popoutTitle, isDesktopApp } from '../lib/desktop';
import { matchesPane } from '../lib/navigationIntent';
import { auth } from '../lib/stores/auth.svelte';
import { ws } from '../lib/stores/workspace.svelte';
import { toasts } from '../lib/toast.svelte';
import { nativePane } from '../lib/nativePane';
import { documentName } from '../lib/openDocument.svelte';
import { ideWindowTitle } from '../modules/ide/store/ideWindowTitle.svelte';

export function paneDocumentTitle(): string | undefined {
  if (router.module === 'agents') return ws.activeSession?.title || undefined;
  return documentName(router.module) || (router.module === 'ide' ? ideWindowTitle.project : undefined);
}

function guestDocument(): string | undefined {
  if (sidePane.status !== 'ready' || !matchesPane(sidePane.commandTarget, auth.me?.id, ws.currentId, sidePane.route)) return;
  return sidePane.documentTitle || undefined;
}

export function paneCommands(read: () => {
  splitModules: SidebarModule[]; mainMeta: { label: string }; sideMeta: { label: string } | null;
  openSidePicker: () => void;
}): void {
  if (isDesktopApp && !isEmbedded && typeof BroadcastChannel !== 'undefined') {
    $effect(() => {
      const user = auth.me?.id;
      if (!user) return;
      void router.parts.join('/');
      const title = paneDocumentTitle() || (isPopout ? popoutTitle().replace(/ — Otto$/, '') : read().mainMeta.label);
      const side = sidePane.visible && guestDocument();
      const windows = windowLocations({
        user, workspace: ws.currentId, title,
        side: side ? {
          title: side,
          label: (sidePane.detached ? 'Detached window' : 'Side pane') + ' · ' + (read().sideMeta?.label ?? windowId),
          focus: () => nativePane.focus('side'),
        } : undefined,
        label: windowId === 'main' ? 'Main window' : 'Window · ' + windowId,
        focus: async () => (await import('#desktop/window')).getCurrentWindow().setFocus(),
        offer: commands => registry.register('other-windows', commands),
        unavailable: () => toasts.warn('The window changed', 'Open command search to find the document again.'),
      });
      $effect(() => {
        void ui.paletteOpen;
        void barStore.focusTick;
        windows.refresh();
      });
      window.addEventListener('focus', windows.refresh);
      return () => { window.removeEventListener('focus', windows.refresh); windows.stop(); };
    });
  }
  // ⌘K: the side-by-side verbs.
  $effect(() => {
    const {splitModules, sideMeta, mainMeta, openSidePicker} = read();
    if (!sidePane.supported) return registry.register('split', []);
    const cmds: Command[] = [
      { id: 'split.pick', title: 'Open side pane…', group: 'Pane', shortcut: '⌘\\', keywords: 'split side by side two panes pane module picker compare', run: () => openSidePicker() },
      ...splitModules
        .filter((m) => m.id !== sidePane.primaryKey && m.id !== (sidePane.active ? sidePane.key : null))
        .map((m) => ({
          id: `split.open-${m.id}`,
          title: `Open ${m.label} side by side`,
          group: 'Pane',
          detail: sidePane.fits || sidePane.detached ? groupLabel(m.group) : 'Widen the window or collapse the sidebar',
          disabled: !sidePane.fits && !sidePane.detached,
          keywords: `split side by side pane ${m.id.replace(/[-/]/g, ' ')} ${m.keywords ?? ''}`,
          run: () => sidePane.open(m.id, { label: m.label }),
        })),
    ];
    if (sidePane.active && sideMeta) {
      const side = sideMeta.label;
      const where = sidePane.detached ? 'Detached window' : 'Side pane';
      const document = guestDocument();
      cmds.push({ id: 'split.locate', title: 'Locate ' + (document || side), group: 'Pane', detail: document ? where + ' · ' + side : where,
        keywords: 'show open document window focus', run: () => sidePane.focusPane() });
      if (sidePane.showing) {
        for (const step of [0.33, 0.67]) {
          cmds.push({
            id: 'split.size-' + step, title: 'Set leading pane to ' + Math.round(step * 100) + '%',
            group: 'Pane', keywords: 'split resize width', run: () => sidePane.setLeading(step),
          });
        }
      }
      if (isDesktopApp) {
        if (sidePane.detached) cmds.push(
          { id: 'split.return', title: 'Return to split', group: 'Pane', keywords: 'pane window attach restore', run: () => sidePane.returnToSplit() },
          { id: 'split.top', title: 'Toggle pane keep on top', group: 'Pane', keywords: 'pane window float', run: () => paneWindowAction('toggle-top') },
          { id: 'split.fill', title: 'Fill display with pane', group: 'Pane', keywords: 'pane window maximize', run: () => paneWindowAction('maximize') },
          { id: 'split.fullscreen', title: 'Toggle pane fullscreen', group: 'Pane', keywords: 'pane window fullscreen', run: () => paneWindowAction('toggle-fullscreen') },
          { id: 'split.display', title: 'Move pane to display…', group: 'Pane', keywords: 'pane window monitor', run: () => showPaneDisplays() },
        );
        else cmds.push(
          { id: 'split.detach-primary', title: 'Detach main pane', group: 'Pane', keywords: 'pane window float display', run: () => sidePane.detachPane('primary') },
          { id: 'split.detach-side', title: 'Detach side pane', group: 'Pane', keywords: 'pane window float display', run: () => sidePane.detachPane('side') },
        );
      }
      cmds.push(
        { id: 'split.close', title: 'Close side pane', group: 'Pane', shortcut: '⌘\\', keywords: `split side by side ${side}`, run: () => sidePane.close() },
        { id: 'split.swap', title: 'Swap panes', group: 'Pane', keywords: `split side by side flip ${side}`, run: () => sidePane.swap() },
        { id: 'split.promote', title: `Open ${side} in main pane`, group: 'Pane', keywords: 'split side by side promote maximize', run: () => sidePane.promote() },
        { id: 'split.reset', title: 'Reset split to 50/50', group: 'Pane', keywords: 'split side by side divider equal half', run: () => sidePane.resetSplit() },
        sidePane.focused
          ? { id: 'split.focus-main', title: `Focus ${mainMeta.label} (main pane)`, group: 'Pane', keywords: 'split pane switch', run: () => sidePane.focusMain() }
          : { id: 'split.focus-side', title: `Focus ${side} (side pane)`, group: 'Pane', keywords: 'split pane switch', run: () => sidePane.focusPane() },
      );
    }
    return registry.register('split', cmds);
  });

  // ⌘K: the side pane's own commands, mirrored (they run in the pane). Ids the
  // window already has — the shell registers the same set in both documents —
  // stay the window's.
  $effect(() => {
    const {sideMeta} = read();
    const target = sidePane.commandTarget;
    const remote = sidePane.active && sidePane.status === 'ready' &&
      matchesPane(target, auth.me?.id, ws.currentId, sidePane.route) ? sidePane.commands : [];
    const visible = sidePane.visible;
    const label = sideMeta?.label ?? 'Side pane';
    const own = new Set(untrack(() => registry.all).filter((c) => !c.id.startsWith('side:')).map((c) => c.id));
    return registry.register(
      'side-pane-commands',
      remote
        .filter((c) => !own.has(c.id))
        .map((c) => ({
          ...c,
          id: `side:${c.id}`,
          disabled: c.disabled || !visible,
          detail: !visible ? 'Show the side pane to run this command' :
            [c.detail, label, sidePane.detached ? 'Detached window' : 'Side pane'].filter(Boolean).join(' · '),
          run: () => {
            if (c.disabled || !sidePane.visible || sidePane.commandTarget !== target ||
                !matchesPane(target, auth.me?.id, ws.currentId, sidePane.route)) {
              toasts.warn('The pane changed', 'Focus the visible pane and choose the command again.');
              return;
            }
            sidePane.post({ type: 'run-command', id: c.id, target });
          },
        })),
    );
  });

}
