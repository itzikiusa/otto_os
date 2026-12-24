// ⌘↵ and ⌘S for a request editor. The URL row (Send) and the row that holds
// Save are separate components, so both ask here whether the key is theirs.
import { ui } from '../../lib/stores/ui.svelte';

/** Only the focused editor answers. The full page also answers while nothing
 *  has focus; the docked panel never does. */
export function ownsRequestKey(e: KeyboardEvent, key: 'Enter' | 's', root: HTMLElement | undefined, compact: boolean): boolean {
  if (!root || !(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey || ui.overlayOpen) return false;
  if (e.repeat || e.defaultPrevented || e.isComposing || e.keyCode === 229 || e.key !== key) return false;
  const active = document.activeElement;
  const scope = root.closest(compact ? '.panel' : '.api-root') ?? root;
  if (!active || active === document.body ? compact : !scope.contains(active)) return false;
  // Save and ⋯ sit in the tab strip but act on the request, so the keys still work there.
  if (active?.closest('.req-end')) return true;
  return !active?.closest('.side-pane, .req-tabs, .page-header-bar');
}
