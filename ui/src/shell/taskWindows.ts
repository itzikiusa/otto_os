// Window handoff is a suggestion. Only IDs travel between windows, and the
// destination re-reads its own task and requires an explicit user gesture.
import { windowId } from '../lib/win';
import { toasts } from '../lib/toast.svelte';
import { taskPicker } from '../lib/taskTargets.svelte';
import { pollWhileVisible } from '../lib/poll';
import { readTasks, taskStorageKey, type TaskScope } from '../lib/workspaceTasks';
import { checkTaskReminders } from './taskReminders';

let bus: BroadcastChannel | undefined;
export let requestedTask = '';
export function clearRequest() { requestedTask = ''; }

export function listenTasks(scope: TaskScope, current: () => boolean) {
  const key = taskStorageKey(scope);
  let closed = false;
  function offer(id: string, title: string) {
    if (closed || !current()) return;
    const task = readTasks(scope)?.tasks.find(t => t.id === id);
    if (!task) return;
    toasts.push('info', title, task.name, 16000, {
      action: { label: 'Review task', run: () => {
        if (closed || !current()) return;
        requestedTask = id;
        taskPicker.scope = { ...scope };
      } },
    });
  }
  const reminders = pollWhileVisible(
    () => checkTaskReminders(scope, () => !closed && current(), offer),
    { ms: 30000 },
  );
  let channel: BroadcastChannel | undefined;
  try {
    channel = new BroadcastChannel('otto.tasks.windows.v1');
    bus = channel;
    channel.onmessage = ({ data }) => {
      if (!data || data.scope !== key || !current()) return;
      if (data.type === 'discover') channel?.postMessage({ scope: key, type: 'here', windowId });
      if (data.type === 'invite' && data.target === windowId && typeof data.task === 'string') offer(data.task, 'Task from another window');
    };
  } catch { /* a browser may block cross-window messaging */ }
  return () => {
    closed = true;
    clearRequest();
    channel?.close();
    if (bus === channel) bus = undefined;
    reminders.stop();
  };
}

export function discoverWindows(scope: TaskScope, receive: (id: string) => void) {
  const channel = bus;
  const key = taskStorageKey(scope);
  const listener = ({ data }: MessageEvent) => {
    if (data?.scope === key && data.type === 'here' && typeof data.windowId === 'string' && data.windowId !== windowId) receive(data.windowId);
  };
  channel?.addEventListener('message', listener);
  channel?.postMessage({ scope: key, type: 'discover' });
  return () => channel?.removeEventListener('message', listener);
}
export function inviteWindow(scope: TaskScope, target: string, task: string) {
  bus?.postMessage({ scope: taskStorageKey(scope), type: 'invite', target, task });
}
