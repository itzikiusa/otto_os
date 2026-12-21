import { LIGHT_HOME, lightMode } from '../lib/lightMode.svelte';
import { router } from '../lib/router.svelte';
import { ws } from '../lib/stores/workspace.svelte';
import { toasts } from '../lib/toast.svelte';
import { createMobileModeFlowController } from '../lib/phone/lightModeFlow';
import { currentRoute, origin, type Screen } from './lightOrigin';

function restoreReading(screen: Screen): void {
  const deadline = performance.now() + 4000;
  function position() {
    if (currentRoute() !== screen.route || ws.currentId !== screen.workspaceId) return;
    const root = document.getElementById('app-content');
    const anchor = screen.anchorId ? document.getElementById(screen.anchorId) : null;
    const viewport = root && [...root.querySelectorAll<HTMLElement>(screen.scroller ?? '.page-body')]
      .find(el => !el.closest('[inert]'));
    // A cold page can arrive after its route or fill its list asynchronously.
    if (performance.now() < deadline && ((screen.anchorId && !anchor) ||
        (screen.scrollTop && (!viewport || viewport.scrollHeight - viewport.clientHeight < screen.scrollTop)))) {
      requestAnimationFrame(position);
      return;
    }
    if (viewport) viewport.scrollTop = screen.scrollTop;
    if (anchor && root?.contains(anchor) && !anchor.closest('[inert]')) anchor.focus({ preventScroll: true });
  }
  requestAnimationFrame(position);
}

export async function selectLightWorkspace(id: string | null): Promise<boolean> {
  if (!id || id === ws.currentId) return true;
  return ws.workspaces.some(w => w.id === id) && await ws.select(id) && ws.currentId === id;
}

export function visitHidden(route: string): void {
  const screen = origin ?? { route: LIGHT_HOME, workspaceId: ws.currentId, scrollTop: 0, anchorId: null };
  const flow = createMobileModeFlowController({ ...screen, currentRoute: screen.route, lightChosen: true });
  if (!flow.enterTemporaryFullVisit(route).entered) return;

  async function returnToOrigin() {
    const from = currentRoute();
    try {
      if (!await selectLightWorkspace(screen.workspaceId)) {
        toasts.info('Check the original workspace and try again.');
        return false;
      }
      if (currentRoute() !== from || lightMode.visit?.returnToOrigin !== returnToOrigin) return false;
      return await router.goChecked(screen.route);
    } catch {
      toasts.info('Couldn’t return to the original workspace. Try again.');
      return false;
    }
  }

  // Consume only after the router commits. A declined leave guard must leave
  // the visit and its return button intact. Browser Back takes this path too.
  lightMode.openFullOnce(route, returnToOrigin, () => {
    const { returned, state } = flow.returnToLightOrigin();
    if (!returned || currentRoute() !== state.currentRoute) return;
    void selectLightWorkspace(state.workspaceId).then(ok => {
      if (ok) restoreReading({ ...screen, scrollTop: state.scrollTop, anchorId: state.anchorId });
      else toasts.info('The original workspace is unavailable.');
    }).catch(() => toasts.info('Couldn’t restore the original workspace.'));
  });
}
