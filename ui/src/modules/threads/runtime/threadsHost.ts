// Threads as a host of the runtime conversation (lib/runtimeThreadPort.ts):
// its view-level slash commands act on the Threads inspector, terminal
// drawer, side chat and panes. Other hosts supply their own handlers.
import { harnessLabel } from '../../../lib/providers';
import type { RuntimeHostCommands } from '../../../lib/runtimeThreadPort';
import { toastError } from '../../../lib/toastError';
import { askFactory, flowOfDraft, flowShortcuts, sendToFactory } from '../factoryHandoff.svelte';
import { projectFolder } from '../projectFolder';
import { threads } from '../threadsStore.svelte';
import { runtimeThreads } from './runtimeThreads.svelte';

export const threadsHostCommands: RuntimeHostCommands = {
  openDiff: (_id, path) => {
    threads.changesFocus = path ?? null;
    threads.setInspectorTab('changes');
  },
  openFiles: () => threads.setInspectorTab('files'),
  openTerminal: (id) => threads.toggleTerminal(id),
  newThread: (id, beside) => void newThread(id, beside),
  sideChat: (id, question) => threads.openSideChat(id, question),
  showTasks: () => threads.showAgentsTasks(),
  factory: {
    load: (id) => {
      const wid = runtimeThreads.get(id)?.workspace_id;
      if (wid) void flowShortcuts.load(wid).catch(() => { /* the popup shows Otto's commands; the next `/` asks again */ });
    },
    commands: (id) => flowShortcuts.commands(runtimeThreads.get(id)?.workspace_id),
    take: async (id, draft, ask) => {
      const session = runtimeThreads.get(id);
      const flow = session ? await flowOfDraft(draft.request, session.workspace_id) : null;
      if (!session || !flow) return 'thread';
      const to = ask ? await askFactory(flow, { label: 'Send to the agent', message: 'The agent here would get the text as you typed it.' }) : 'factory';
      if (to === 'factory') sendToFactory({ ...draft, folder: session.cwd }, flow);
      return to;
    },
  },
};

async function newThread(id: string, beside: boolean): Promise<void> {
  const session = runtimeThreads.get(id);
  if (!session) return;
  if (!beside) return threads.startNewThread({ workspaceId: session.workspace_id, cwd: session.cwd });
  const cwd = await projectFolder(session.cwd);
  // Its repository is not known any more: the person picks the folder.
  if (!cwd) return threads.startNewThread({ workspaceId: session.workspace_id });
  try {
    const { provider, model } = session;
    const created = await runtimeThreads.start(session.workspace_id, {
      provider,
      cwd,
      title: `${harnessLabel(provider)} thread`,
      model: model ?? null,
      prompt: '',
    });
    threads.openBeside(created.id);
  } catch (e) {
    toastError('Couldn’t start thread', e);
  }
}
