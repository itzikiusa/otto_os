// Open the CI/CD page on one Argo CD application from anywhere (a Jenkins
// deploy stage's "Open in Argo CD", the Environments tab's Live column): the
// application becomes that connection's kept selection, the page shell
// (CiPage) switches to the connection (`otto:ci-select`), and the Argo CD
// console takes the request — also when the page is already mounted.
import { router } from '../../../lib/router.svelte';
import { rememberSelection } from '../../../lib/lastSelection';
import { selectArgoApp, setArgoViewState } from './argoViewState';
import { appKey } from './argoModel';

export interface ArgoOpenRequest {
  connection: string;
  app: string;
  ns?: string;
}

class ArgoOpen {
  pending = $state<ArgoOpenRequest | null>(null);

  open(req: ArgoOpenRequest): void {
    selectArgoApp(req.connection, appKey({ name: req.app, app_namespace: req.ns }));
    setArgoViewState(req.connection, { phoneApp: true });
    rememberSelection('ci.connection', req.connection);
    rememberSelection('ci.provider', 'argocd');
    this.pending = req;
    // The page shell switches to the connection when it is already open (CiPage).
    window.dispatchEvent(new CustomEvent('otto:ci-select', { detail: req.connection }));
    router.go('ci');
  }

  /** The console of `connection` takes the request (once). */
  take(connection: string): ArgoOpenRequest | null {
    const p = this.pending;
    if (!p || p.connection !== connection) return null;
    this.pending = null;
    return p;
  }
}

export const argoOpen = new ArgoOpen();
