import { readTasks, type TaskScope } from '../lib/workspaceTasks.ts';

// Only load task actions for a due reminder. A workspace change during
// loading must not mark another user's reminder as delivered.
export async function checkTaskReminders(
  scope: TaskScope, current: () => boolean, offer: (id: string, title: string) => void,
) {
  const visible = () => current() && document.visibilityState !== 'hidden';
  if (!visible()) return;
  const now = Date.now();
  if (!readTasks(scope)?.tasks.some(t => t.details?.reminder && t.details.reminder <= now && !t.details.archived)) return;
  const { reminderDue } = await import('../lib/workspaceTasksActions.ts');
  if (!visible()) return;
  for (const task of readTasks(scope)?.tasks ?? []) {
    if (reminderDue(scope, task, Date.now())) offer(task.id, 'Return to blocked task');
  }
}
