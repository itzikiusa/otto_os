// Module-level UI view state for the API page so switching modules and
// returning preserves the active view (request / environments / automation)
// and RequestBuilder sub-tab within the same workspace.

import type { Id } from '../../lib/api/types';

export type ApiPageView =
  | { kind: 'request' }
  | { kind: 'environments'; envId: Id | null }
  | { kind: 'automation'; id: Id }
  | { kind: 'automations' }
  | { kind: 'repo'; id: Id };

export type ApiBuilderTab = 'params' | 'headers' | 'body' | 'auth' | 'settings' | 'scripts' | 'docs';

class ApiPageState {
  view = $state<ApiPageView>({ kind: 'request' });
  builderTab = $state<ApiBuilderTab>('params');
  // Keep list filters in memory only. A search may include a private URL.
  collectionSearch = $state('');
  collectionMethod = $state('ALL');
  historySearch = $state('');
  historyOutcome = $state<'all' | 'failed' | 'succeeded'>('all');

  private resetFilters(): void {
    this.collectionSearch = this.historySearch = '';
    this.collectionMethod = 'ALL';
    this.historyOutcome = 'all';
  }

  private workspaceId: string | null = null;

  /** Track workspace changes across mounts. Returns true only when switching
   *  to a different API-client home workspace (rare: the home was removed),
   *  which resets the view. Switching the active workspace never does. */
  syncWorkspace(wsId: string): boolean {
    if (this.workspaceId === wsId) return false;
    const switched = this.workspaceId !== null;
    this.workspaceId = wsId;
    if (switched) {
      this.resetFilters();
      this.view = { kind: 'request' };
    }
    return switched;
  }

  reset(): void {
    this.resetFilters();
    this.view = { kind: 'request' };
    this.builderTab = 'params';
    this.workspaceId = null;
  }

  resetForTests(): void {
    this.reset();
  }
}

export const apiPageState = new ApiPageState();

if (typeof window !== 'undefined') {
  window.addEventListener('otto:auth-changed', () => apiPageState.reset());
}
