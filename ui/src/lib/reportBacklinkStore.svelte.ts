import { api } from './api/client';
import type { ProductStory } from './api/types/product';
import { rememberSelection } from './lastSelection';
import { lightMode, lightRouteAllowed } from './lightMode.svelte';
import { selectedPullRequest } from './prSelection';
import { isReportBacklinkRoute, linkedStoryId, stepReportBacklink, type ReportBacklinkTarget } from './reportBacklink';
import { router } from './router.svelte';
import { auth } from './stores/auth.svelte';
import { git } from './stores/git.svelte';
import { ws } from './stores/workspace.svelte';
import { taskTargets } from './taskTargets.svelte';
import { winKey } from './win';

// Keep only the local destination identity. The report owns the occurrence bookmark.
let link = $state.raw<ReportBacklinkTarget | null>(null);
let stopWatch: (() => void) | null = null;
let attempt = 0;

function foreground(): ReportBacklinkTarget | null {
  if (router.parts.length !== 1) return null;
  if (router.module === 'ci' && ws.currentId) return taskTargets.ci?.(ws.currentId) ?? null;
  if (router.module !== 'git') return null;
  const repoId = git.activeRepoId;
  if (!repoId || git.subTabFor(repoId) !== 'prs') return null;
  const number = selectedPullRequest(repoId);
  return number ? { repoId, number } : null;
}

function clear(): void {
  ++attempt;
  link = null;
  stopWatch?.();
  stopWatch = null;
}

function remember(target: ReportBacklinkTarget, cleanup?: () => void): void {
  clear();
  const source = router.parts;
  const workspace = ws.currentId;
  const user = auth.me?.id;
  let entered = false;
  link = target;
  stopWatch = $effect.root(() => {
    $effect(() => {
      // Back during a lazy destination load can return to a new copy of the
      // source route before the console ever registers a selected build.
      if (ws.currentId !== workspace || auth.me?.id !== user || (router.module === 'ide' && router.parts !== source)) {
        clear();
        return;
      }
      const step = stepReportBacklink(router.parts, target, entered, foreground());
      if (step === 'entered') entered = true;
      else if (step === 'clear') clear();
    });
    return cleanup;
  });
}

// Recheck scope after every read. The source can cancel if its modal or
// occurrence changed without changing the route while the lookup was pending.
type BeforeNavigate = () => void | boolean;
function lookup(feature: 'product' | 'ci') {
  const ticket = ++attempt;
  const workspace = ws.currentId;
  const user = auth.me?.id;
  const source = router.parts;
  const hash = window.location.hash;
  const current = () => ticket === attempt && user === auth.me?.id && workspace === ws.currentId
    && auth.can(feature, 'view') && (!lightMode.active || lightRouteAllowed(feature));
  const atSource = () => current() && source === router.parts && hash === window.location.hash;
  if (!user || !workspace || source[0] !== 'ide' || source[1] !== 'security' || !atSource()) return null;
  return {
    workspace, atSource,
    async navigate(path: string, before?: BeforeNavigate) {
      if (!atSource() || before?.() === false) return false;
      return await router.goChecked(path) && current() && window.location.hash === '#/' + path;
    },
  };
}

export const reportBacklink = {
  remember(repoId: string, number: number): void {
    remember({ repoId, number });
  },
  async openIssue(accountId: string, key: string, beforeNavigate?: BeforeNavigate): Promise<boolean> {
    const request = lookup('product');
    if (!request || !accountId.trim() || !key.trim()) return false;
    try {
      const rows = await api.get<ProductStory[]>(`/workspaces/${request.workspace}/product/stories`);
      const storyId = linkedStoryId(rows, request.workspace, accountId, key);
      if (!storyId || !await request.navigate('product/' + storyId, beforeNavigate)) return false;
      remember({ storyId });
      return true;
    } catch {
      return false;
    }
  },
  async openBuild(controller: string, job: string, number: number, beforeNavigate?: BeforeNavigate): Promise<boolean> {
    const request = lookup('ci');
    if (!request || !controller.trim() || !job.trim() || !Number.isSafeInteger(number) || number <= 0) return false;
    try {
      const [{ jenkinsApi }, { jenkinsOpen }] = await Promise.all([
        import('./api/jenkins'),
        import('./jenkins/jenkinsOpen.svelte'),
      ]);
      if (!request.atSource()) return false;
      const ctrl = await jenkinsApi.getController(controller);
      if (!request.atSource() || ctrl.id !== controller || (ctrl.workspace_id && ctrl.workspace_id !== request.workspace)) return false;
      const build = await jenkinsApi.verifyBuild(controller, job, number, new AbortController().signal);
      if (build.detail.number !== number || !await request.navigate('ci', beforeNavigate)) return false;
      // The per-window selection handles a cold mount. The event also switches
      // an already mounted CI page from a different provider.
      rememberSelection(winKey('ci.connection'), controller);
      jenkinsOpen.select({ controller, job, number });
      const pending = jenkinsOpen.pending;
      remember({ controller, job, number }, () => {
        if (pending && pending === jenkinsOpen.pending) jenkinsOpen.take(controller);
      });
      window.dispatchEvent(new CustomEvent('otto:ci-select', { detail: controller }));
      return true;
    } catch {
      return false;
    }
  },
  get visible(): boolean {
    if (!link) return false;
    const active = foreground();
    return isReportBacklinkRoute(router.parts, link, active)
      || ('repoId' in link && !!active && 'repoId' in active && active.repoId === link.repoId && active.number === link.number);
  },
  back(): void {
    // A declined draft guard leaves the current destination and its link intact.
    router.backTo('ide/security');
  },
  clear,
};
