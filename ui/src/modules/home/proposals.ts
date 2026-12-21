import type { ImprovementEdit } from '../../lib/api/types';
import type { TodayRow } from './today.svelte';

export function proposalPath(scope: { user: string; workspace: string }, allowed: boolean) {
  return allowed && scope.user && scope.workspace
    ? '/workspaces/' + encodeURIComponent(scope.workspace) + '/improvement/edits?status=pending' : '';
}

export function proposalRows(edits: ImprovementEdit[], workspace: string, inspect: (id: string) => void): TodayRow[] {
  return edits.filter(edit => edit.status === 'pending' && edit.workspace_id === workspace).map(edit => ({
    id: 'edit:' + edit.id, title: edit.target_ref, word: 'Review', kind: 'Self-improvement',
    detail: `Proposed ${edit.target} edit · ${edit.risk} risk · View diff`, at: edit.created_at,
    tone: 'warning', icon: 'edit', open: () => inspect(edit.id),
  }));
}
