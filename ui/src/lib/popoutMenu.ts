// "Open in New Window" rows for ctxMenu (sessions, DB tabs, Design Hall
// artifacts). Desktop app only: outside the Rune shell these return no rows,
// so web / phone menus never offer a window they can't open.

import type { MenuItem } from './contextmenu.svelte';
import { isDesktopApp, openPopout } from './desktop';
import { toasts } from './toast.svelte';
import { toastError } from './toastError';

/** `route` without the leading `#/` (e.g. `agents/<id>`, `database/<id>`). */
export function popoutItems(route: string, title?: string): MenuItem[] {
  if (!isDesktopApp) return [];
  return [
    {
      label: 'Open in New Window',
      icon: 'external',
      action: () =>
        void openPopout(route, title).catch((e: unknown) =>
          toastError('Couldn’t open window', e),
        ),
    },
  ];
}

/** True when pop-out windows exist (callers that build their own menu). */
export const canPopout = isDesktopApp;
