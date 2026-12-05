import type { Session } from '../../lib/api/types';
import type { MenuItem } from '../../lib/contextmenu.svelte';
import { runtimeThreadMenu } from './runtime/runtimeMenu';
import { isRuntimeThread } from './runtime/runtimeThreads.svelte';
import { buildThreadMenu } from './threadMenu';

/** Build the complete menu before opening it so its rows stay under the pointer. */
export function threadPageMore(
  target: Session | null,
  build: (items: MenuItem[]) => MenuItem[],
): MenuItem[] {
  if (!target) return build([]);
  return build(isRuntimeThread(target) ? runtimeThreadMenu(target.id) : buildThreadMenu(target));
}
