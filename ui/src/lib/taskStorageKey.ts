import type { TaskScope } from './workspaceTasks.ts';

export function taskStorageKey(scope: TaskScope): string {
  return 'otto.tasks.v1.' + JSON.stringify([scope.user, scope.workspace]);
}
